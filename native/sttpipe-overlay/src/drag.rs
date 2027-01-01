use crate::layout::clamp_anchor;

const DRAG_THRESHOLD: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragMode {
    Relative,
    Absolute,
}

pub fn drag_mode(relative_available: bool) -> DragMode {
    if relative_available {
        DragMode::Relative
    } else {
        DragMode::Absolute
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DragState {
    pub start_pointer: (f64, f64),
    pub start_surface_pos: (i32, i32),
    pub start_anchor: (i32, i32),
    pub mode: DragMode,
    pub relative_dx: f64,
    pub relative_dy: f64,
    pub moved: bool,
}

impl DragState {
    pub fn begin(
        pointer: (f64, f64),
        surface_pos: (i32, i32),
        anchor: (i32, i32),
        mode: DragMode,
    ) -> Self {
        Self {
            start_pointer: pointer,
            start_surface_pos: surface_pos,
            start_anchor: anchor,
            mode,
            relative_dx: 0.0,
            relative_dy: 0.0,
            moved: false,
        }
    }

    pub fn motion(
        &mut self,
        pointer: (f64, f64),
        committed_surface_pos: (i32, i32),
        handle_size: (i32, i32),
        output_size: (i32, i32),
    ) -> (i32, i32) {
        if self.mode != DragMode::Absolute {
            return self.start_anchor;
        }
        let dx = (committed_surface_pos.0 as f64 + pointer.0)
            - (self.start_surface_pos.0 as f64 + self.start_pointer.0);
        let dy = (committed_surface_pos.1 as f64 + pointer.1)
            - (self.start_surface_pos.1 as f64 + self.start_pointer.1);
        if !self.moved && dx * dx + dy * dy > DRAG_THRESHOLD * DRAG_THRESHOLD {
            self.moved = true;
        }
        if !self.moved {
            return self.start_anchor;
        }
        clamp_anchor(
            (
                self.start_anchor.0 + dx.round() as i32,
                self.start_anchor.1 + dy.round() as i32,
            ),
            handle_size,
            output_size,
        )
    }

    pub fn relative_motion(
        &mut self,
        dx: f64,
        dy: f64,
        handle_size: (i32, i32),
        output_size: (i32, i32),
    ) -> (i32, i32) {
        if self.mode != DragMode::Relative {
            return self.start_anchor;
        }
        self.relative_dx += dx;
        self.relative_dy += dy;
        if !self.moved
            && self.relative_dx * self.relative_dx + self.relative_dy * self.relative_dy
                > DRAG_THRESHOLD * DRAG_THRESHOLD
        {
            self.moved = true;
        }
        if !self.moved {
            return self.start_anchor;
        }
        clamp_anchor(
            (
                self.start_anchor.0 + self.relative_dx.round() as i32,
                self.start_anchor.1 + self.relative_dy.round() as i32,
            ),
            handle_size,
            output_size,
        )
    }

    pub fn finish(&self, anchor: (i32, i32)) -> Option<(i32, i32)> {
        self.moved.then_some(anchor)
    }
}

pub fn apply_absolute_drag_motion(
    drag: &mut DragState,
    pointer: (f64, f64),
    committed_surface_pos: (i32, i32),
    handle_size: (i32, i32),
    output_size: (i32, i32),
) -> Option<(i32, i32)> {
    if drag.mode != DragMode::Absolute {
        return None;
    }
    Some(drag.motion(pointer, committed_surface_pos, handle_size, output_size))
}

pub fn apply_relative_drag_motion(
    drag: &mut DragState,
    dx: f64,
    dy: f64,
    handle_size: (i32, i32),
    output_size: (i32, i32),
) -> Option<(i32, i32)> {
    if drag.mode != DragMode::Relative {
        return None;
    }
    Some(drag.relative_motion(dx, dy, handle_size, output_size))
}

/// Ends the active drag, saving the current anchor only when it moved. Taking
/// `drag` guarantees a later release or focus loss cannot save a second time.
pub fn finish_active_drag(
    drag: &mut Option<DragState>,
    anchor: &mut (i32, i32),
    preferred_anchor: &mut (i32, i32),
    anchor_explicit: &mut bool,
) -> Option<(i32, i32)> {
    let drag = drag.take()?;
    let saved = drag.finish(*anchor)?;
    *anchor = saved;
    *preferred_anchor = saved;
    *anchor_explicit = true;
    Some(saved)
}

/// Finishes any active drag and clears pointer focus state when the pointer
/// leaves or its capability disappears.
pub fn clear_pointer_interaction(
    drag: &mut Option<DragState>,
    pointer_focused: &mut bool,
    pointer_pos: &mut (f64, f64),
    anchor: &mut (i32, i32),
    preferred_anchor: &mut (i32, i32),
    anchor_explicit: &mut bool,
) -> Option<(i32, i32)> {
    *pointer_focused = false;
    *pointer_pos = (0.0, 0.0);
    finish_active_drag(drag, anchor, preferred_anchor, anchor_explicit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_click_without_movement_does_nothing() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Absolute);
        let anchor = drag.motion((12.0, 11.0), (100, 100), handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(drag.finish(anchor), None);
    }

    #[test]
    fn drag_motion_past_threshold_updates_and_clamps_anchor() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Absolute);
        let anchor = drag.motion((30.0, 25.0), (100, 100), handle, output);
        assert_eq!(anchor, (120, 115));
        assert_eq!(drag.finish(anchor), Some((120, 115)));

        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Absolute);
        let anchor = drag.motion((1000.0, 600.0), (100, 100), handle, output);
        assert_eq!(anchor, (780, 586));
        let anchor = drag.motion((-200.0, -200.0), (100, 100), handle, output);
        assert_eq!(anchor, (20, 14));
    }

    #[test]
    fn drag_accounts_for_surface_movement_during_commits() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (90, 90), (100, 100), DragMode::Absolute);
        // Surface moved by 20px with the pointer, local coordinate is unchanged.
        let anchor = drag.motion((10.0, 10.0), (110, 90), handle, output);
        assert_eq!(anchor, (120, 100));
    }

    #[test]
    fn drag_mode_uses_relative_when_available_and_falls_back_otherwise() {
        assert_eq!(drag_mode(true), DragMode::Relative);
        assert_eq!(drag_mode(false), DragMode::Absolute);

        let handle = (40, 28);
        let output = (800, 600);
        let mut relative = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        // Absolute pointer motion must not move a relative drag.
        let anchor = relative.motion((30.0, 25.0), (120, 120), handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(relative.finish(anchor), None);

        let mut absolute = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Absolute);
        // Relative motion must not move an absolute fallback drag.
        let anchor = absolute.relative_motion(20.0, 15.0, handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(absolute.finish(anchor), None);
    }

    #[test]
    fn relative_drag_accumulates_and_clamps() {
        let handle = (40, 28);
        let output = (800, 600);

        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        let anchor = drag.relative_motion(3.0, 1.0, handle, output);
        assert_eq!(anchor, (103, 101));
        let anchor = drag.relative_motion(-1.0, 2.0, handle, output);
        assert_eq!(anchor, (102, 103));
        assert_eq!(drag.finish(anchor), Some((102, 103)));

        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        let anchor = drag.relative_motion(5000.0, 5000.0, handle, output);
        assert_eq!(anchor, (780, 586));
        // Returning to the start recovers the original anchor (no clamping drift).
        let anchor = drag.relative_motion(-5000.0, -5000.0, handle, output);
        assert_eq!(anchor, (100, 100));

        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        let anchor = drag.relative_motion(-5000.0, -5000.0, handle, output);
        assert_eq!(anchor, (20, 14));
    }

    #[test]
    fn relative_drag_threshold_uses_accumulated_motion() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        let anchor = drag.relative_motion(1.5, 0.5, handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(drag.finish(anchor), None);
        // Still within the threshold when accumulated.
        let anchor = drag.relative_motion(1.0, 0.5, handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(drag.finish(anchor), None);
        // Accumulated 3.5, 1.5 crosses the threshold and keeps the full offset.
        let anchor = drag.relative_motion(1.0, 0.5, handle, output);
        assert_eq!(anchor, (104, 102));
        assert_eq!(drag.finish(anchor), Some((104, 102)));
    }

    #[test]
    fn relative_drag_surface_motion_does_not_feed_back_into_anchor() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (90, 90), (100, 100), DragMode::Relative);
        // The surface moved with the pointer after commit, but relative deltas
        // are the sole source of anchor movement so it is applied only once.
        assert_eq!(drag.motion((10.0, 10.0), (140, 110), handle, output), (100, 100));
        let anchor = drag.relative_motion(20.0, 0.0, handle, output);
        assert_eq!(anchor, (120, 100));
        assert_eq!(drag.finish(anchor), Some((120, 100)));
    }

    #[test]
    fn pointer_leave_finishes_moved_drag_once_and_clears_focus() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = Some(DragState::begin(
            (10.0, 10.0),
            (100, 100),
            (100, 100),
            DragMode::Relative,
        ));
        let moved_anchor = drag
            .as_mut()
            .unwrap()
            .relative_motion(10.0, 5.0, handle, output);
        let mut anchor = moved_anchor;
        let mut preferred = moved_anchor;
        let mut explicit = false;
        let mut focused = true;
        let mut pointer_pos = (10.0, 10.0);
        let saved = clear_pointer_interaction(
            &mut drag,
            &mut focused,
            &mut pointer_pos,
            &mut anchor,
            &mut preferred,
            &mut explicit,
        );
        assert_eq!(saved, Some(moved_anchor));
        assert!(drag.is_none(), "leave must clear the active drag");
        assert!(!focused, "leave must clear pointer focus");
        assert_eq!(pointer_pos, (0.0, 0.0));
        assert_eq!(preferred, moved_anchor);
        assert!(explicit);
        // A later release cannot save a second time.
        assert_eq!(
            finish_active_drag(&mut drag, &mut anchor, &mut preferred, &mut explicit),
            None
        );

        // An unmoved click still clears without saving.
        let mut drag = Some(DragState::begin(
            (10.0, 10.0),
            (100, 100),
            (100, 100),
            DragMode::Relative,
        ));
        let mut anchor = (100, 100);
        let mut preferred = (100, 100);
        let mut explicit = false;
        let mut focused = true;
        let mut pointer_pos = (12.0, 11.0);
        assert_eq!(
            clear_pointer_interaction(
                &mut drag,
                &mut focused,
                &mut pointer_pos,
                &mut anchor,
                &mut preferred,
                &mut explicit,
            ),
            None
        );
        assert!(drag.is_none() && !focused && !explicit);
    }

    #[test]
    fn pointer_capability_loss_finishes_drag_and_release_is_idempotent() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = Some(DragState::begin(
            (10.0, 10.0),
            (100, 100),
            (100, 100),
            DragMode::Relative,
        ));
        let moved_anchor = drag
            .as_mut()
            .unwrap()
            .relative_motion(20.0, -10.0, handle, output);
        let mut anchor = moved_anchor;
        let mut preferred = moved_anchor;
        let mut explicit = false;
        let mut focused = true;
        let mut pointer_pos = (20.0, 5.0);
        let first = clear_pointer_interaction(
            &mut drag,
            &mut focused,
            &mut pointer_pos,
            &mut anchor,
            &mut preferred,
            &mut explicit,
        );
        assert_eq!(first, Some(moved_anchor));
        assert!(drag.is_none() && !focused);
        assert_eq!(
            finish_active_drag(&mut drag, &mut anchor, &mut preferred, &mut explicit),
            None
        );
        assert_eq!(anchor, moved_anchor);
        assert_eq!(preferred, moved_anchor);
        assert!(explicit);
    }

    #[test]
    fn drag_event_wiring_prevents_double_movement() {
        let handle = (40, 28);
        let output = (800, 600);

        // Fallback absolute drag applies absolute motion only.
        let mut drag = DragState::begin(
            (10.0, 10.0),
            (100, 100),
            (100, 100),
            DragMode::Absolute,
        );
        let anchor = apply_absolute_drag_motion(
            &mut drag,
            (30.0, 25.0),
            (100, 100),
            handle,
            output,
        )
        .unwrap();
        assert_eq!(anchor, (120, 115));
        assert_eq!(
            apply_relative_drag_motion(&mut drag, 20.0, 15.0, handle, output),
            None
        );
        assert_eq!(drag.finish(anchor), Some((120, 115)));

        // Relative drag applies relative motion only, even with surface moves.
        let mut drag = DragState::begin(
            (10.0, 10.0),
            (90, 90),
            (100, 100),
            DragMode::Relative,
        );
        assert_eq!(
            apply_absolute_drag_motion(
                &mut drag,
                (30.0, 25.0),
                (120, 110),
                handle,
                output,
            ),
            None
        );
        let anchor = apply_relative_drag_motion(&mut drag, 20.0, 15.0, handle, output).unwrap();
        assert_eq!(anchor, (120, 115));
        assert_eq!(
            apply_absolute_drag_motion(
                &mut drag,
                (50.0, 50.0),
                (140, 130),
                handle,
                output,
            ),
            None
        );
        assert_eq!(drag.finish(anchor), Some((120, 115)));
    }
}
