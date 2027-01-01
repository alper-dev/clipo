//! Tiny immediate-mode widget kit on top of the Direct2D renderer.
//!
//! Widgets draw themselves, register a hit rectangle, and animate their own
//! hover state. Clicks are resolved by the panel after painting, by looking up
//! the hit rectangle under the pointer.

use std::collections::HashMap;

use super::render::{Font, Rect, Renderer};
use crate::theme::{Palette, Rgba};

pub const TEXT_FAMILY: &str = crate::fonts::FAMILY;
pub const DISPLAY_FAMILY: &str = crate::fonts::FAMILY;

pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Hover transitions run for a fixed time so they start and finish smoothly
/// instead of snapping on the first frame and trailing off slowly.
const HOVER_SECONDS: f32 = 0.12;

pub struct Anims {
    /// Keyed by a type name and a slot, so several rows of the same kind (the
    /// recent tiles) each keep their own hover value instead of sharing one.
    items: HashMap<(u32, &'static str), (f32, f32)>,
}

impl Anims {
    pub fn new() -> Self {
        Self {
            items: HashMap::new(),
        }
    }

    pub fn goal(&mut self, id: &'static str, goal: f32) -> f32 {
        self.goal_slot(0, id, goal)
    }

    pub fn goal_slot(&mut self, slot: u32, id: &'static str, goal: f32) -> f32 {
        let entry = self.items.entry((slot, id)).or_insert((goal, goal));
        entry.1 = goal;
        entry.0
    }

    /// Forget every animation for one owner (for example a closed menu).
    pub fn forget(&mut self, id: &'static str) {
        self.items.retain(|(_, name), _| *name != id);
    }

    /// Advance every animation. Returns true while anything is still moving.
    pub fn step(&mut self, dt: f32) -> bool {
        let step = (dt / HOVER_SECONDS).clamp(0.0, 1.0);
        let mut moving = false;
        for (value, goal) in self.items.values_mut() {
            let delta = *goal - *value;
            if delta > 0.0001 {
                *value = (*value + step).min(*goal);
                moving |= (*goal - *value).abs() > 0.0001;
            } else if delta < -0.0001 {
                *value = (*value - step).max(*goal);
                moving |= (*goal - *value).abs() > 0.0001;
            } else {
                *value = *goal;
            }
        }
        moving
    }
}

pub struct Ui<'a, H: Copy + Eq> {
    pub r: &'a mut Renderer,
    pub p: Palette,
    pub hits: &'a mut Vec<(H, Rect)>,
    pub anims: &'a mut Anims,
    pub mouse: (f32, f32),
    pub clip: Rect,
}

impl<H: Copy + Eq> Ui<'_, H> {
    pub fn hovered(&self, rect: Rect) -> bool {
        rect.contains(self.mouse.0, self.mouse.1)
    }

    /// Register a hit and animate hover towards 1 or 0.
    pub fn interact(&mut self, hit: H, key: &'static str, rect: Rect) -> (bool, f32) {
        self.interact_at(hit, key, 0, rect)
    }

    /// Like `interact`, but with a slot number so repeated rows keep separate
    /// hover animations while sharing one name.
    pub fn interact_at(
        &mut self,
        hit: H,
        key: &'static str,
        slot: u32,
        rect: Rect,
    ) -> (bool, f32) {
        let hovered = self.hovered(rect) && self.clip.contains(self.mouse.0, self.mouse.1);
        if self.clip.intersects(&rect) {
            self.hits.push((hit, rect));
        }
        let current = self
            .anims
            .goal_slot(slot, key, if hovered { 1.0 } else { 0.0 });
        (hovered, ease_in_out(current))
    }

    /// A bar slider, 0..=100. The whole rect is grabbable, which is why
    /// callers pass a row-height rect rather than the thin track. Just
    /// slanted round bars, with no track or pill behind them.
    pub fn slider(&mut self, hit: H, key: &'static str, rect: Rect, value: u8) {
        let _ = self.interact(hit, key, rect);

        let count = (((rect.width() - 16.0) / 11.0).floor() as usize).clamp(8, 18);
        let pad = 9.0;
        let inner = (rect.width() - pad * 2.0).max(1.0);
        let pitch = inner / count as f32;
        let bar_h = (rect.height() - 10.0).max(8.0);
        let half_h = bar_h / 2.0;
        let center_y = rect.top + rect.height() / 2.0;
        let skew = (bar_h * 0.14).min(2.6);
        let inactive = self.p.text_faint.alpha(0.55);
        let active = self.p.text;
        let progress = (value as f32 / 100.0).clamp(0.0, 1.0) * count as f32;
        let active_count = progress.floor() as usize;
        let partial = progress - active_count as f32;

        for i in 0..count {
            let amount = if i < active_count {
                1.0
            } else if i == active_count {
                partial
            } else {
                0.0
            };
            let color = inactive.mix(active, amount);
            let x = rect.left + pad + (i as f32 + 0.5) * pitch;
            self.r.stroke_line_round(
                (x - skew, center_y + half_h - 1.0),
                (x + skew, center_y - half_h + 1.0),
                3.2,
                color,
            );
        }
    }

    pub fn text(&mut self, text: &str, font: Font, rect: Rect, color: Rgba) {
        self.r.text(text, font, rect, color);
    }

    pub fn text_centered(&mut self, text: &str, font: Font, rect: Rect, color: Rgba) {
        let (w, h) = self.r.measure(text, &font, rect.width() + 40.0);
        let x = rect.left + (rect.width() - w) / 2.0;
        let y = rect.top + (rect.height() - h) / 2.0;
        self.r
            .text(text, font, Rect::new(x, y, w.max(1.0), h.max(1.0)), color);
    }

    // -- surfaces -----------------------------------------------------------

    pub fn card(&mut self, rect: Rect, radius: f32) {
        self.r.fill_round(rect, radius, self.p.surface);
        self.r
            .stroke_round(rect.inset(0.5), (radius - 0.5).max(0.0), 1.0, self.p.border);
    }

    // -- controls -----------------------------------------------------------

    /// A compact select value: current label plus a chevron, right aligned.
    pub fn select_trigger(
        &mut self,
        hit: H,
        key: &'static str,
        rect: Rect,
        label: &str,
        open: bool,
    ) {
        self.select_trigger_inner(hit, key, rect, label, open, None);
    }

    /// Language select value with an inline flag emoji before the label.
    pub fn select_trigger_flag(
        &mut self,
        hit: H,
        key: &'static str,
        rect: Rect,
        label: &str,
        open: bool,
        flag: &str,
    ) {
        self.select_trigger_inner(hit, key, rect, label, open, Some(flag));
    }

    fn select_trigger_inner(
        &mut self,
        hit: H,
        key: &'static str,
        rect: Rect,
        label: &str,
        open: bool,
        flag: Option<&str>,
    ) {
        let (hovered, t) = self.interact(hit, key, rect);
        let font = Font::new(TEXT_FAMILY, 12.0);
        let (w, _) = self.r.measure(label, &font, 1_000.0);
        let chev = 14.0;
        let gap = 5.0;
        let flag_w = if flag.is_some() { 20.0 } else { 0.0 };
        let flag_gap = if flag.is_some() { 6.0 } else { 0.0 };
        let total = flag_w + flag_gap + w + gap + chev;
        let x = rect.right - total;
        let color = if open {
            self.p.text
        } else if hovered {
            self.p.text_muted.mix(self.p.text, 0.35 + t * 0.65)
        } else {
            self.p.text_muted.mix(self.p.text, 0.55)
        };
        if let Some(flag) = flag {
            self.r.text(
                flag,
                Font::new(crate::fonts::EMOJI_FAMILY, 14.0),
                Rect::new(
                    x,
                    rect.top + (rect.height() - 16.0) / 2.0,
                    flag_w,
                    16.0,
                ),
                color,
            );
        }
        let text_x = x + flag_w + flag_gap;
        self.r.text(
            label,
            font,
            Rect::new(text_x, rect.top + (rect.height() - 18.0) / 2.0, w + 2.0, 18.0),
            color,
        );
        self.r.icon(
            "chevron-down",
            Rect::new(
                text_x + w + gap,
                rect.top + (rect.height() - 14.0) / 2.0,
                chev,
                14.0,
            ),
            13.0,
            if open { self.p.accent } else { color },
        );
    }

    /// Simple rounded button. `primary` uses the coral action fill.
    pub fn button(
        &mut self,
        hit: H,
        key: &'static str,
        rect: Rect,
        label: &str,
        primary: bool,
    ) {
        self.button_with_icon(hit, key, rect, label, None, primary);
    }

    /// Button with a leading Lucide icon, for action buttons in Settings.
    pub fn button_icon(
        &mut self,
        hit: H,
        key: &'static str,
        rect: Rect,
        label: &str,
        icon: &str,
        primary: bool,
    ) {
        self.button_with_icon(hit, key, rect, label, Some(icon), primary);
    }

    fn button_with_icon(
        &mut self,
        hit: H,
        key: &'static str,
        rect: Rect,
        label: &str,
        icon: Option<&str>,
        primary: bool,
    ) {
        let (_, t) = self.interact(hit, key, rect);
        let radius = 10.0_f32.min(rect.height() / 2.0);
        let fg = if primary {
            let bg = self.p.accent.mix(self.p.accent_hover, t);
            self.r.fill_round(rect, radius, bg);
            self.p.on_accent
        } else {
            let bg = self.p.bg.mix(self.p.surface_hover, t);
            self.r.fill_round(rect, radius, bg);
            self.r.stroke_round(
                rect.inset(0.5),
                (radius - 0.5).max(0.0),
                1.0,
                self.p.border.mix(self.p.border_strong, t),
            );
            self.p.text
        };
        let font = Font::new(TEXT_FAMILY, 12.0).bold();
        if let Some(icon) = icon {
            let (tw, _) = self.r.measure(label, &font, 1_000.0);
            let icon_size = 16.0;
            let gap = 6.0;
            let total = icon_size + gap + tw;
            let x = rect.left + (rect.width() - total) / 2.0;
            // Text caps sit about 2 DIP above the rect's geometric middle;
            // lift the icon by the same amount so the row reads as aligned.
            let icon_top = rect.top + (rect.height() - icon_size) / 2.0 - 2.0;
            self.r.icon(
                icon,
                Rect::new(x, icon_top, icon_size, icon_size),
                icon_size,
                fg,
            );
            self.r.text(
                label,
                font,
                Rect::new(
                    x + icon_size + gap,
                    rect.top + (rect.height() - 18.0) / 2.0,
                    tw + 2.0,
                    18.0,
                ),
                fg,
            );
        } else {
            self.text_centered(label, font, rect, fg);
        }
    }

    /// Pill toggle. `hover_key` and `value_key` must be distinct statics.
    pub fn toggle(
        &mut self,
        hit: H,
        hover_key: &'static str,
        value_key: &'static str,
        rect: Rect,
        on: bool,
    ) {
        let (_, t) = self.interact(hit, hover_key, rect);
        let track = Rect::new(
            rect.right - 38.0,
            rect.top + (rect.height() - 22.0) / 2.0,
            38.0,
            22.0,
        );

        let track_color = if on {
            self.p.accent.mix(self.p.accent_hover, t * 0.7)
        } else {
            self.p.surface_active.mix(self.p.surface_hover, t * 0.6)
        };
        self.r.fill_round(track, 11.0, track_color);
        if !on {
            self.r
                .stroke_round(track.inset(0.5), 10.5, 1.0, self.p.border);
        }

        let progress = self.anims.goal(value_key, if on { 1.0 } else { 0.0 });
        let knob_x = track.left + 3.0 + 16.0 * ease_in_out(progress);
        let knob = Rect::new(knob_x, track.top + 3.0, 16.0, 16.0);
        let knob_color = if on { self.p.on_accent } else { self.p.text_muted };
        self.r.fill_round(knob, 8.0, knob_color);
    }

    pub fn chip(&mut self, rect: Rect, text: &str, active: bool) {
        if active {
            self.r.fill_round(rect, 7.0, self.p.primary);
            self.text_centered(
                text,
                Font::new(TEXT_FAMILY, 10.5).bold(),
                rect,
                self.p.on_primary,
            );
        } else {
            self.r.stroke_round(rect.inset(0.5), 6.5, 1.0, self.p.border);
            self.text_centered(
                text,
                Font::new(TEXT_FAMILY, 10.5),
                rect,
                self.p.text_muted,
            );
        }
    }

    pub fn section_label(&mut self, rect: Rect, text: &str) {
        self.r.text(
            text,
            Font::new(TEXT_FAMILY, 10.5).bold(),
            rect,
            self.p.text_muted,
        );
    }

    pub fn divider(&mut self, x: f32, y: f32, w: f32) {
        self.r.fill(Rect::new(x, y, w, 1.0), self.p.border);
    }

    pub fn glyph_button(&mut self, hit: H, key: &'static str, rect: Rect, icon: &str) {
        let (_, t) = self.interact(hit, key, rect);
        if t > 0.01 {
            self.r.fill_round(
                rect,
                9.0,
                self.p.surface_hover.alpha(t * 0.8),
            );
        }
        let color = self.p.text_muted.mix(self.p.text, t);
        self.r.icon(icon, rect, 16.0, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_transition_is_smooth_and_bounded() {
        let mut anims = Anims::new();
        assert_eq!(anims.goal_slot(0, "ctx.option", 0.0), 0.0);
        assert_eq!(anims.goal_slot(0, "ctx.option", 1.0), 0.0);
        let mut elapsed = 0.0;
        while anims.step(0.015) {
            elapsed += 0.015;
            assert!(elapsed < 0.5);
        }
        assert!(elapsed <= HOVER_SECONDS);
        assert_eq!(anims.goal_slot(0, "ctx.option", 1.0), 1.0);
        anims.forget("ctx.option");
        assert_eq!(anims.goal_slot(0, "ctx.option", 0.25), 0.25);
    }
}
