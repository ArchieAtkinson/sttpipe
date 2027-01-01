use std::time::{Duration, Instant};

pub const OPEN_DURATION: Duration = Duration::from_millis(240);
pub const CLOSE_DURATION: Duration = Duration::from_millis(180);
pub const HEIGHT_DURATION: Duration = Duration::from_millis(140);
pub const FRAME_INTERVAL: Duration = Duration::from_millis(16);

#[derive(Debug, Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
    active: bool,
}

impl Tween {
    fn new(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            start: Instant::now(),
            duration: Duration::ZERO,
            active: false,
        }
    }

    fn target(&self) -> f32 {
        self.to
    }

    fn value(&self, now: Instant) -> f32 {
        if !self.active {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(self.start);
        let progress = if self.duration.is_zero() {
            1.0
        } else {
            (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
        };
        let eased = 1.0 - (1.0 - progress).powi(3);
        self.from + (self.to - self.from) * eased
    }

    fn retarget(&mut self, target: f32, now: Instant, duration: Duration) {
        let current = self.value(now);
        self.from = current;
        self.to = target;
        self.start = now;
        self.duration = duration;
        self.active = (current - target).abs() > 0.001 && !duration.is_zero();
    }

    fn is_running(&self, now: Instant) -> bool {
        if !self.active {
            return false;
        }
        now.saturating_duration_since(self.start) < self.duration
    }
}

#[derive(Debug, Clone)]
pub struct DraftAnimation {
    open: Tween,
    height: Tween,
    present: bool,
}

impl Default for DraftAnimation {
    fn default() -> Self {
        Self::new()
    }
}

impl DraftAnimation {
    pub fn new() -> Self {
        Self {
            open: Tween::new(0.0),
            height: Tween::new(0.0),
            present: false,
        }
    }

    pub fn update(&mut self, present: bool, target_height: f32, now: Instant) {
        if present {
            if self.open.target() < 1.0 {
                self.open.retarget(1.0, now, OPEN_DURATION);
                self.height
                    .retarget(target_height.max(0.0), now, OPEN_DURATION);
            } else if (self.height.target() - target_height).abs() > 0.5 {
                self.height
                    .retarget(target_height.max(0.0), now, HEIGHT_DURATION);
            }
            self.present = true;
        } else {
            if self.present {
                self.open.retarget(0.0, now, CLOSE_DURATION);
                self.height.retarget(0.0, now, CLOSE_DURATION);
            }
            self.present = false;
        }
    }

    pub fn open_fraction(&self, now: Instant) -> f32 {
        self.open.value(now).clamp(0.0, 1.0)
    }

    pub fn height(&self, now: Instant) -> f32 {
        self.height.value(now).max(0.0)
    }

    pub fn text_alpha(&self, now: Instant) -> f32 {
        let progress = ((self.open_fraction(now) - DRAFT_TEXT_START)
            / (DRAFT_TEXT_END - DRAFT_TEXT_START))
            .clamp(0.0, 1.0);
        progress * progress * (3.0 - 2.0 * progress)
    }

    pub fn is_visible(&self, now: Instant) -> bool {
        self.present
            || self.open.target() > 0.0
            || self.open.value(now) > 0.0
            || self.height.value(now) > 0.0
    }

    pub fn is_animating(&self, now: Instant) -> bool {
        self.open.is_running(now) || self.height.is_running(now)
    }
}

pub const FORM_DURATION: Duration = Duration::from_millis(220);
pub const CONTENT_SLIDE: f32 = 12.0;
/// Draft text begins fading in early in the open animation, before the
/// plugin/display items reveal.
const DRAFT_TEXT_START: f32 = 0.08;
const DRAFT_TEXT_END: f32 = 0.80;

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// Width of the animated handle between the dot and pill endpoints.
pub fn form_handle_width(dot_width: f32, pill_width: f32, expansion: f32) -> f32 {
    lerp(dot_width, pill_width, expansion.clamp(0.0, 1.0)).max(1.0)
}

/// Height of the animated handle between the dot and pill endpoints.
pub fn form_handle_height(dot_height: f32, pill_height: f32, expansion: f32) -> f32 {
    lerp(dot_height, pill_height, expansion.clamp(0.0, 1.0)).max(1.0)
}

/// Horizontal slide offset for fading row contents. Slides in from the right
/// and lands at zero in the pill form.
pub fn form_content_offset(expansion: f32) -> f32 {
    (1.0 - expansion.clamp(0.0, 1.0)) * CONTENT_SLIDE
}

const ITEM_REVEAL_STATE_START: f32 = 0.04;
const ITEM_REVEAL_TAG_START: f32 = 0.06;
const ITEM_REVEAL_DISPLAY_BASE: f32 = 0.22;
const ITEM_REVEAL_DISPLAY_STAGGER: f32 = 0.06;
const ITEM_REVEAL_MAX_START: f32 = 0.90;

/// Explicit reveal role for a row item. Display items carry their zero-based
/// position among display/plugin items in configured row order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevealRole {
    State,
    Tag,
    Display(usize),
}

/// Expansion value where an item with `role` begins revealing.
pub fn item_reveal_start(role: RevealRole) -> f32 {
    match role {
        RevealRole::State => ITEM_REVEAL_STATE_START,
        RevealRole::Tag => ITEM_REVEAL_TAG_START,
        RevealRole::Display(index) => (ITEM_REVEAL_DISPLAY_BASE
            + index as f32 * ITEM_REVEAL_DISPLAY_STAGGER)
            .min(ITEM_REVEAL_MAX_START),
    }
}

/// Per-item reveal progress for an item with an explicit `role`.
/// State starts first, tag next, and plugin/display items last after a
/// generous delay so they never lead the draft text on open; display items
/// are staggered only among themselves. Every item finishes at the fully
/// expanded endpoint. Because the curve is monotonic in both expansion and
/// start time, collapsing a pill naturally reverses the order: later items
/// retract toward the dot before earlier ones.
pub fn item_reveal_progress(expansion: f32, role: RevealRole) -> f32 {
    let expansion = expansion.clamp(0.0, 1.0);
    let start = item_reveal_start(role);
    let duration = (1.0 - start).max(0.05);
    let t = ((expansion - start) / duration).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Centre of the state dot moving from the handle centre in the dot form to
/// its slot at the left end of the row in the pill form.
pub fn form_dot_center_x(expansion: f32, center_x: f32, slot_x: f32) -> f32 {
    lerp(center_x, slot_x, expansion.clamp(0.0, 1.0))
}

#[derive(Debug, Clone)]
pub struct FormAnimation {
    expansion: Tween,
}

impl FormAnimation {
    pub fn new(expanded: bool) -> Self {
        Self {
            expansion: Tween::new(if expanded { 1.0 } else { 0.0 }),
        }
    }

    pub fn update(&mut self, expanded: bool, now: Instant) {
        let target = if expanded { 1.0 } else { 0.0 };
        if (self.expansion.target() - target).abs() > 0.001 {
            self.expansion.retarget(target, now, FORM_DURATION);
        }
    }

    pub fn expansion(&self, now: Instant) -> f32 {
        self.expansion.value(now).clamp(0.0, 1.0)
    }

    pub fn is_animating(&self, now: Instant) -> bool {
        self.expansion.is_running(now)
    }

    /// True while the panel is collapsing from the pill back to the dot.
    pub fn is_closing(&self, now: Instant) -> bool {
        self.expansion.target() < 0.5 && self.expansion.is_running(now)
    }
}

/// Progress of the silence light travelling back into the handle dot during
/// the close animation: 1 at the expanded endpoint, 0 at the collapsed dot.
pub fn light_merge_progress(expansion: f32) -> f32 {
    expansion.clamp(0.0, 1.0)
}

/// Opacity of the silence light while merging into the dot. It stays solid
/// through the early collapse, then fades as it settles onto the dot.
pub fn light_merge_alpha(expansion: f32) -> f32 {
    let t = (expansion.clamp(0.0, 1.0) / 0.5).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_and_close_reach_their_endpoints() {
        let now = Instant::now();
        let mut anim = DraftAnimation::new();
        anim.update(true, 80.0, now);
        assert!(anim.is_animating(now));
        assert_eq!(anim.open_fraction(now + OPEN_DURATION), 1.0);
        assert_eq!(anim.height(now + OPEN_DURATION), 80.0);
        assert!(!anim.is_animating(now + OPEN_DURATION));

        anim.update(false, 0.0, now + OPEN_DURATION);
        let closing = now + OPEN_DURATION;
        assert!(anim.is_visible(closing));
        assert_eq!(anim.open_fraction(closing + CLOSE_DURATION), 0.0);
        assert_eq!(anim.height(closing + CLOSE_DURATION), 0.0);
        assert!(!anim.is_visible(closing + CLOSE_DURATION));
        assert!(!anim.is_animating(closing + CLOSE_DURATION));
    }

    #[test]
    fn retargeting_preserves_the_current_value() {
        let now = Instant::now();
        let mut anim = DraftAnimation::new();
        anim.update(true, 80.0, now);
        let mid = now + Duration::from_millis(80);
        let before = anim.open_fraction(mid);
        anim.update(true, 110.0, mid);
        assert!((anim.open_fraction(mid) - before).abs() < 0.001);
        assert!((anim.open_fraction(mid + OPEN_DURATION) - 1.0).abs() < 0.001);
    }

    #[test]
    fn height_changes_while_open_use_the_short_duration() {
        let now = Instant::now();
        let mut anim = DraftAnimation::new();
        anim.update(true, 80.0, now);
        let opened = now + OPEN_DURATION;
        anim.update(true, 110.0, opened);
        assert_eq!(anim.height(opened + HEIGHT_DURATION), 110.0);
        assert!(!anim.is_animating(opened + HEIGHT_DURATION));
    }

    #[test]
    fn content_reappearing_mid_close_reverses_in_place() {
        let now = Instant::now();
        let mut anim = DraftAnimation::new();
        anim.update(true, 80.0, now);
        let opened = now + OPEN_DURATION;
        anim.update(false, 0.0, opened);
        let mid = opened + Duration::from_millis(90);
        let height = anim.height(mid);
        let open = anim.open_fraction(mid);
        assert!(height > 0.0 && height < 80.0);
        anim.update(true, 80.0, mid);
        assert!((anim.open_fraction(mid) - open).abs() < 0.001);
        assert!((anim.height(mid) - height).abs() < 0.001);
        assert!(anim.is_visible(mid));
        assert_eq!(anim.open_fraction(mid + OPEN_DURATION), 1.0);
    }

    #[test]
    fn text_fades_in_and_out_with_open_fraction() {
        let now = Instant::now();
        let mut anim = DraftAnimation::new();
        assert_eq!(anim.text_alpha(now), 0.0);
        anim.update(true, 80.0, now);
        assert_eq!(anim.text_alpha(now + OPEN_DURATION), 1.0);
        assert!(anim.text_alpha(now + Duration::from_millis(80)) < 1.0);
        let opened = now + OPEN_DURATION;
        anim.update(false, 0.0, opened);
        assert_eq!(anim.text_alpha(opened + CLOSE_DURATION), 0.0);
    }

    #[test]
    fn form_animation_expands_and_collapses_to_endpoints() {
        let now = Instant::now();
        let mut anim = FormAnimation::new(false);
        assert_eq!(anim.expansion(now), 0.0);
        assert!(!anim.is_animating(now));
        anim.update(true, now);
        assert!(anim.is_animating(now));
        let mid = anim.expansion(now + FORM_DURATION / 2);
        assert!(mid > 0.0 && mid < 1.0);
        assert_eq!(anim.expansion(now + FORM_DURATION), 1.0);
        assert!(!anim.is_animating(now + FORM_DURATION));

        let expanded = now + FORM_DURATION;
        anim.update(false, expanded);
        let mid = anim.expansion(expanded + FORM_DURATION / 2);
        assert!(mid > 0.0 && mid < 1.0);
        assert_eq!(anim.expansion(expanded + FORM_DURATION), 0.0);
    }

    #[test]
    fn form_animation_retargets_from_current_value() {
        let now = Instant::now();
        let mut anim = FormAnimation::new(false);
        anim.update(true, now);
        let mid = anim.expansion(now + Duration::from_millis(70));
        assert!(mid > 0.0 && mid < 1.0);
        anim.update(false, now + Duration::from_millis(70));
        assert!((anim.expansion(now + Duration::from_millis(70)) - mid).abs() < 0.001);
        assert!(anim.expansion(now + Duration::from_millis(120)) < mid);
        assert_eq!(
            anim.expansion(now + Duration::from_millis(70) + FORM_DURATION),
            0.0
        );
    }

    #[test]
    fn form_geometry_endpoints_and_midpoint_are_monotonic() {
        let widths: Vec<f32> = [0.0, 0.25, 0.5, 0.75, 1.0]
            .into_iter()
            .map(|t| form_handle_width(24.0, 180.0, t))
            .collect();
        assert_eq!(widths.first(), Some(&24.0));
        assert_eq!(widths.last(), Some(&180.0));
        assert!(widths.windows(2).all(|pair| pair[1] > pair[0]));

        let offsets: Vec<f32> = [0.0, 0.5, 1.0]
            .into_iter()
            .map(form_content_offset)
            .collect();
        assert!(offsets[0] > offsets[1] && offsets[1] > offsets[2]);
        assert_eq!(offsets.last(), Some(&0.0));

        assert_eq!(form_dot_center_x(0.0, 100.0, 40.0), 100.0);
        assert_eq!(form_dot_center_x(1.0, 100.0, 40.0), 40.0);
        let mid = form_dot_center_x(0.5, 100.0, 40.0);
        assert!(mid < 100.0 && mid > 40.0);
    }

    #[test]
    fn item_reveal_is_ordered_and_reverses_on_close() {
        let roles = [
            RevealRole::State,
            RevealRole::Tag,
            RevealRole::Display(0),
            RevealRole::Display(1),
        ];
        for step in 0..=100 {
            let e = step as f32 / 100.0;
            let progresses: Vec<f32> = roles
                .iter()
                .map(|role| item_reveal_progress(e, *role))
                .collect();
            for pair in progresses.windows(2) {
                assert!(
                    pair[1] <= pair[0] + 1e-6,
                    "later item led earlier item at expansion {e}: {progresses:?}"
                );
            }
        }
        let mid: Vec<f32> = roles
            .iter()
            .map(|role| item_reveal_progress(0.5, *role))
            .collect();
        assert!(
            mid[0] > mid[1] && mid[1] > mid[2] && mid[2] > mid[3],
            "{mid:?}"
        );

        let opened: Vec<f32> = roles
            .iter()
            .map(|role| item_reveal_progress(1.0, *role))
            .collect();
        assert!(opened.iter().all(|p| (*p - 1.0).abs() < 1e-6));

        // Descending expansion is the close animation: later roles reach zero
        // at higher expansion values, so they retract before earlier items.
        let mut onset: Vec<Option<f32>> = vec![None; roles.len()];
        for step in (0..=100).rev() {
            let e = step as f32 / 100.0;
            for (index, role) in roles.iter().enumerate() {
                if item_reveal_progress(e, *role) > 1e-6 {
                    onset[index] = Some(e);
                }
            }
        }
        let onset: Vec<f32> = onset.into_iter().map(|v| v.unwrap()).collect();
        assert!(
            onset[0] < onset[1] && onset[1] < onset[2] && onset[2] < onset[3],
            "close onset order should be reverse of open: {onset:?}"
        );
    }

    #[test]
    fn hidden_and_idle_do_not_animate() {
        let now = Instant::now();
        let mut anim = DraftAnimation::new();
        assert!(!anim.is_animating(now));
        assert!(!anim.is_visible(now));
        anim.update(false, 0.0, now);
        assert!(!anim.is_animating(now));
        assert!(!anim.is_visible(now));
    }

    #[test]
    fn form_animation_reports_closing_only_while_collapsing() {
        let now = Instant::now();
        let mut form = FormAnimation::new(false);
        assert!(!form.is_closing(now));
        form.update(true, now);
        assert!(!form.is_closing(now));
        let expanded = now + FORM_DURATION;
        form.update(false, expanded);
        assert!(form.is_closing(expanded));
        assert!(form.is_closing(expanded + FORM_DURATION / 2));
        assert!(!form.is_closing(expanded + FORM_DURATION));
    }

    #[test]
    fn light_merge_progress_and_alpha_span_the_collapse() {
        assert_eq!(light_merge_progress(1.0), 1.0);
        assert_eq!(light_merge_progress(0.0), 0.0);
        let mut previous = 0.0;
        for step in 0..=20 {
            let expansion = step as f32 / 20.0;
            let progress = light_merge_progress(expansion);
            assert!(progress >= previous);
            previous = progress;
        }
        assert_eq!(light_merge_alpha(1.0), 1.0);
        assert_eq!(light_merge_alpha(0.5), 1.0);
        assert_eq!(light_merge_alpha(0.0), 0.0);
        assert!(light_merge_alpha(0.25) > 0.0 && light_merge_alpha(0.25) < 1.0);
    }
}
