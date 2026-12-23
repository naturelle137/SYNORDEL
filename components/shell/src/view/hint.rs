//! Labels beside the bars. A bar is too small to show them itself, so they
//! have a surface of their own.

use alloc::rc::Rc;
use alloc::string::String;
use core::time::Duration;

use synordel_appkit::contracts::common::{Rect, Size};
use synordel_appkit::ui::*;
use synordel_appkit::{Kit, LayerHandle, run_popup};
use synordel_rt::exec::select;
use synordel_rt::time::{Instant, sleep, timeout};

use crate::shell::Shell;
use crate::state::Hint;

/// The pointer has to rest before the first label.
const REST: Duration = Duration::from_millis(350);
/// After one the next ones come at once.
const NEXT: Duration = Duration::from_millis(400);
/// The pointer may rest there for another reason.
const LONGEST: Duration = Duration::from_secs(4);
const HEIGHT: u32 = 28;

struct Label {
    text: String,
}

impl App for Label {
    type Message = ();

    fn view(&self, _: &Cx) -> Element<()> {
        let plate = row![text(self.text.as_str()).role(TextRole::Small)]
            .padding_xy(10, 0)
            .height(HEIGHT as i32)
            .background(Tone::Raised)
            .border(Tone::LineStrong)
            .cut(Cut::Control);
        row![plate].align_items(Align::Start).into()
    }

    fn update(&mut self, (): (), _: &Cx) -> Task<()> {
        Task::none()
    }

    fn close_requested(&mut self, _: &Cx) -> Task<()> {
        Task::none()
    }

    fn background(&self) -> Tone {
        Tone::Transparent
    }
}

impl Shell {
    /// Shows labels as long as the component lives.
    pub(crate) async fn run_hints(
        self: &Rc<Self>,
        kit: &Kit,
        bar: &LayerHandle,
        rail: &LayerHandle,
    ) {
        let mut seen = 0;
        let mut last: Option<Instant> = None;
        loop {
            let hint = self.state.borrow().hint.clone();
            let Some(hint) = hint else {
                self.watch.next(&mut seen).await;
                continue;
            };
            let changed = async {
                while self.state.borrow().hint.as_ref() == Some(&hint) {
                    self.watch.next(&mut seen).await;
                }
            };
            let quick = last.is_some_and(|last| last.elapsed() < NEXT);
            let show = async {
                if !quick {
                    sleep(REST).await;
                }
                let layer = if hint.rail { rail } else { bar };
                let (anchor, size) = self.hint_place(&hint);
                let label = Label {
                    text: hint.text.clone(),
                };
                let label = run_popup(kit, layer, anchor, size, label);
                let _ = timeout(LONGEST, label).await;
                // Nothing more until the pointer is somewhere else.
                core::future::pending::<()>().await;
            };
            let start = Instant::now();
            select(changed, show).await;
            if quick || start.elapsed() >= REST {
                last = Some(Instant::now());
            }
        }
    }

    /// Beside the rail, or below the bar. The surface is wider than the label,
    /// whose width only the interface knows.
    fn hint_place(&self, hint: &Hint) -> (Rect, Size) {
        let scale = self.state.borrow().preferences.scale;
        let px = |logical: u32| logical * scale / 100;
        let letters = hint.text.chars().count() as u32;
        let size = Size {
            width: px(letters * 9 + 24),
            height: px(HEIGHT),
        };
        let at = &hint.at;
        let (x, y) = match hint.rail {
            true => (
                at.right() + px(12) as i32,
                at.y + (at.h - size.height as i32) / 2,
            ),
            false => (at.x, at.bottom() + px(8) as i32),
        };
        let anchor = Rect {
            x,
            y,
            width: 1,
            height: 0,
        };
        (anchor, size)
    }
}
