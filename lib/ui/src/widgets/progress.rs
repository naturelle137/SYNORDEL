//! Progress of running work.

use crate::element::{Children, Limits, Role, Semantics, Size, Widget};
use crate::theme::Tone;
use crate::{LayoutCx, PaintCx};
use alloc::string::String;
use core::time::Duration;
use synordel_gfx::Rect;

pub struct Progress {
    share: Option<f32>,
    label: String,
    tone: Tone,
}

/// Line that fills with real progress from 0 to 1.
pub fn progress(share: f32) -> Progress {
    Progress {
        share: Some(share.clamp(0.0, 1.0)),
        label: String::new(),
        tone: Tone::Accent,
    }
}

/// Work without a known end: a segment moves along the line.
pub fn working() -> Progress {
    Progress {
        share: None,
        ..progress(0.0)
    }
}

impl Progress {
    /// What is running, for assistive technology.
    pub fn label(self, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    pub fn tone(self, tone: Tone) -> Self {
        Self { tone, ..self }
    }
}

super::leaf!(Progress);

/// Time the segment takes from end to end.
const ROUND: Duration = Duration::from_millis(1600);

impl<M: 'static> Widget<M> for Progress {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        limits.fit(limits.full_width(cx.px(160)), cx.px(4))
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        cx.fill(area, cx.color(Tone::Line));
        let color = cx.color(self.tone);
        if let Some(share) = self.share {
            // The end is cut at 45°, except when the line is full.
            let end = area.w as f32 * share;
            let cut = (area.h as f32).min(area.w as f32 - end).min(end);
            let h = area.h as f32;
            if end > 0.0 {
                cx.polygon(&[(0.0, 0.0), (end, 0.0), (end - cut, h), (0.0, h)], color);
            }
            return;
        }
        let now = cx.now().as_nanos();
        let round = ROUND.as_nanos();
        // Without motion the segment steps on twice a second.
        let steps = if cx.theme().motion {
            cx.request_frame();
            round
        } else {
            let half = Duration::from_millis(500);
            cx.wake_at(half * (now / half.as_nanos() + 1) as u32);
            4 * half.as_nanos()
        };
        let mut at = (now % steps) as f32 / steps as f32;
        if !cx.theme().motion {
            at = libm::floorf(at * 4.0) / 4.0;
        }
        let length = area.w / 4;
        let x = if cx.theme().motion {
            ((area.w + length) as f32 * at) as i32 - length
        } else {
            (area.w as f32 * at) as i32
        };
        let segment = Rect::new(x, 0, length, area.h).intersect(&area);
        cx.fill(segment, color);
    }

    fn semantics(&self, _: &()) -> Option<Semantics> {
        let value = self.share.map_or(String::new(), |s| {
            alloc::format!("{}%", libm::roundf(s * 100.0))
        });
        Some(Semantics::new(Role::Progress, self.label.as_str()).value(value))
    }
}
