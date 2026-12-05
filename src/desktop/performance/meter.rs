use std::time::{Duration, Instant};

use gpui::{Pixels, div, prelude::*, px, relative, rgb};

use crate::desktop::{ACCENT, LINE, MUTED, SELECTED, WELL};

const FLOOR_DB: f32 = -60.0;
const FALL_DB_PER_SEC: f32 = 30.0;

pub(super) struct Level {
    db: f32,
    last_tick: Option<Instant>,
    clip_until: Option<Instant>,
    clipping: bool,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            db: FLOOR_DB,
            last_tick: None,
            clip_until: None,
            clipping: false,
        }
    }
}

impl Level {
    pub fn tick(&mut self, sample_peak: f32, now: Instant) -> bool {
        let before = (self.db, self.clipping);
        let elapsed = self.last_tick.replace(now).map_or(0.0, |then| {
            now.saturating_duration_since(then).as_secs_f32()
        });
        let measured = (20.0 * sample_peak.log10()).max(FLOOR_DB);
        self.db = measured.max(self.db - elapsed * FALL_DB_PER_SEC);
        if sample_peak >= 1.0 {
            self.clip_until = Some(now + Duration::from_secs(1));
        }
        self.clipping = self.clip_until.is_some_and(|until| now < until);
        before != (self.db, self.clipping)
    }

    pub fn reading(&self) -> String {
        if self.db <= FLOOR_DB {
            "−∞ dB".to_owned()
        } else {
            let db = self.db.round() as i32;
            if db > 0 {
                format!("{db:+} dB")
            } else {
                format!("{db} dB")
            }
        }
    }

    pub fn vertical(&self, height: Pixels) -> impl IntoElement {
        let fraction = ((self.db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0);
        div()
            .relative()
            .w(px(6.0))
            .h(height)
            .overflow_hidden()
            .rounded_sm()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL))
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(relative(fraction))
                    .bg(rgb(ACCENT)),
            )
    }

    pub fn clip_indicator(&self) -> impl IntoElement {
        div()
            .px_1()
            .rounded_sm()
            .text_xs()
            .bg(rgb(if self.clipping { ACCENT } else { SELECTED }))
            .text_color(rgb(if self.clipping { WELL } else { MUTED }))
            .child("CLIP")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_over_full_scale_lights_clip_for_one_second_as_the_meter_falls() {
        let mut level = Level::default();
        let start = Instant::now();
        assert!(level.tick(1.1, start));
        assert!(level.db > 0.0 && level.clipping);
        level.tick(0.0, start + Duration::from_millis(500));
        assert!(level.db < -14.0 && level.clipping);
        level.tick(0.0, start + Duration::from_secs(1));
        assert!(!level.clipping);
        level.tick(0.0, start + Duration::from_secs(3));
        assert_eq!(level.db, FLOOR_DB);
    }
}
