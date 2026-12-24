//! System icons.

use crate::element::{Children, Limits, Size, Widget};
use crate::theme::{Tone, size};
use crate::{LayoutCx, PaintCx, UpdateCx};
use synordel_gfx::Icon;

/// Colours of an icon: monochrome in one tone, or two-tone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tones(pub Tone, pub Tone);

pub struct IconView {
    icon: Option<Icon>,
    size: i32,
    tones: Tones,
}

/// System icon by name, for example `object` or `close`; 16 px. An unknown
/// name keeps the space empty.
pub fn icon(name: &str) -> IconView {
    IconView {
        icon: Icon::named(name),
        size: size::ICON,
        tones: Tones(Tone::TextSecondary, Tone::TextSecondary),
    }
}

impl IconView {
    pub fn size(self, size: i32) -> Self {
        Self { size, ..self }
    }

    /// One colour for the whole icon.
    pub fn tone(self, tone: Tone) -> Self {
        Self {
            tones: Tones(tone, tone),
            ..self
        }
    }

    /// The two-tone form with a blue accent, for objects and applications.
    pub fn two_tone(self) -> Self {
        Self {
            tones: Tones(Tone::Text, Tone::Accent),
            ..self
        }
    }
}

super::leaf!(IconView);

impl<M: 'static> Widget<M> for IconView {
    type State = ();

    fn update(&self, old: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        self.size != old.size
    }

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let side = cx.px(self.size);
        limits.fit(side, side)
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        if let Some(icon) = &self.icon {
            let (side, area) = (cx.px(self.size), cx.size());
            let (primary, accent) = (cx.color(self.tones.0), cx.color(self.tones.1));
            let (x, y) = ((area.w - side) / 2, (area.h - side) / 2);
            cx.icon(icon, x, y, side, primary, accent);
        }
    }

    fn shrinks(&self) -> bool {
        false
    }
}
