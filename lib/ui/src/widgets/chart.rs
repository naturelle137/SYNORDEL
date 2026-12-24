//! Charts for measured values: one axis, one accent series, optionally a
//! quiet second one for comparison.

use crate::context::PointerAction;
use crate::element::{Children, Limits, Role, Semantics, Size, Widget};
use crate::texts::Texts;
use crate::theme::{TextRole, Tone};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use synordel_gfx::text::{Align, Features, LayoutOptions};
use synordel_gfx::{Chamfer, Point, Rect};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Spark,
    Area,
    Bars,
}

pub struct Chart {
    form: Form,
    values: Rc<[f32]>,
    second: Option<(String, Rc<[f32]>)>,
    name: String,
    labels: Vec<String>,
    /// Upper end of the axis; otherwise the next round number.
    max: Option<f32>,
    /// Values the width stands for; fewer start at the right.
    capacity: usize,
    format: Rc<dyn Fn(f32) -> String>,
    describe: Option<Rc<dyn Fn(usize) -> String>>,
}

impl Chart {
    fn new(form: Form, values: impl Into<Rc<[f32]>>) -> Self {
        let values = values.into();
        Self {
            form,
            capacity: values.len(),
            values,
            second: None,
            name: String::new(),
            labels: Vec::new(),
            max: None,
            format: Rc::new(|v| alloc::format!("{v:.0}")),
            describe: None,
        }
    }

    /// What is measured, shown with the value below the pointer.
    pub fn name(self, name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..self
        }
    }

    /// Fixed upper end, for example 100 for per cent.
    pub fn max(self, max: f32) -> Self {
        Self {
            max: Some(max),
            ..self
        }
    }

    /// Number of values the whole width stands for: a running chart keeps its
    /// scale of time while it fills from the right.
    pub fn capacity(self, count: usize) -> Self {
        Self {
            capacity: count.max(self.values.len()),
            ..self
        }
    }

    /// Writes a value with its unit.
    pub fn format(self, format: impl Fn(f32) -> String + 'static) -> Self {
        Self {
            format: Rc::new(format),
            ..self
        }
    }

    /// Says what a value belongs to, for example its time.
    pub fn describe(self, describe: impl Fn(usize) -> String + 'static) -> Self {
        Self {
            describe: Some(Rc::new(describe)),
            ..self
        }
    }

    /// Labels below the bars.
    pub fn labels<S: Into<String>>(self, labels: impl IntoIterator<Item = S>) -> Self {
        Self {
            labels: labels.into_iter().map(Into::into).collect(),
            ..self
        }
    }

    /// Second series of the same unit as a grey line.
    pub fn compare(self, name: impl Into<String>, values: impl Into<Rc<[f32]>>) -> Self {
        Self {
            second: Some((name.into(), values.into())),
            ..self
        }
    }

    /// Upper end of the axis.
    fn top(&self) -> f32 {
        if let Some(max) = self.max {
            return max.max(f32::MIN_POSITIVE);
        }
        let second = self.second.iter().flat_map(|s| s.1.iter());
        let highest = self
            .values
            .iter()
            .chain(second)
            .fold(0.0f32, |a, &b| a.max(b));
        if self.form == Form::Spark {
            return highest.max(f32::MIN_POSITIVE);
        }
        round_up(highest)
    }
}

/// Next number of the form 1, 2, 4 (not 5: it has no round half), 5, 10 · 10ⁿ.
fn round_up(value: f32) -> f32 {
    if !(value.is_finite() && value > 0.0) {
        return 1.0;
    }
    let power = libm::powf(10.0, libm::floorf(libm::log10f(value)));
    let steps = [1.0, 2.0, 4.0, 6.0, 8.0, 10.0];
    let step = steps.into_iter().find(|s| s * power >= value * 0.9999);
    step.unwrap_or(10.0) * power
}

/// Small line without axis, for rows and cards.
pub fn sparkline(values: impl Into<Rc<[f32]>>) -> Chart {
    Chart::new(Form::Spark, values)
}

/// Values over time as a line with a filled area.
pub fn area_chart(values: impl Into<Rc<[f32]>>) -> Chart {
    Chart::new(Form::Area, values)
}

/// Amounts of separate things as bars.
pub fn bar_chart(values: impl Into<Rc<[f32]>>) -> Chart {
    Chart::new(Form::Bars, values)
}

super::leaf!(Chart);

impl Chart {
    /// Area of the values: below the line for the legend, above the labels.
    fn plot(&self, size: Size, gutter: i32, px: impl Fn(i32) -> i32) -> Rect {
        match self.form {
            Form::Spark => Rect::new(0, 0, size.w, size.h),
            _ => {
                // Half a line for the uppermost label, more for the legend or
                // the values above the bars.
                let named = self.second.is_some() || self.says_values();
                let top = if named { px(28) } else { px(8) };
                let below = if self.labels.is_empty() {
                    px(8)
                } else {
                    px(22)
                };
                let bottom = (size.h - below).max(top);
                Rect::from_edges(0, top.min(size.h), (size.w - gutter).max(0), bottom)
            }
        }
    }

    /// Few bars carry their values and need no axis.
    fn says_values(&self) -> bool {
        self.form == Form::Bars && self.values.len() <= 8
    }

    /// Width of the labels of the axis at the right.
    fn gutter(&self, cx: &mut PaintCx<'_>) -> i32 {
        if self.form == Form::Spark || self.says_values() {
            return 0;
        }
        let style = cx.style(TextRole::Small).features(Features::TABULAR);
        let top = self.top();
        let widest = [top, top / 2.0, 0.0].into_iter().fold(0, |w, value| {
            let label = (self.format)(value);
            w.max(cx.text(&label, &style, &LayoutOptions::label(1e6)).width())
        });
        widest + cx.px(8)
    }

    /// Horizontal place of a value as share of the width.
    fn place(&self, index: usize, count: usize) -> f32 {
        let missing = self.capacity.max(count) - count;
        let steps = (self.capacity.max(count) - 1).max(1);
        (missing + index) as f32 / steps as f32
    }

    /// Value nearest to a horizontal position.
    fn nearest(&self, x: i32, width: i32) -> Option<usize> {
        let count = self.values.len();
        if count == 0 || width <= 0 {
            return None;
        }
        if self.form == Form::Bars {
            return Some((x.clamp(0, width - 1) as usize * count) / width as usize);
        }
        let steps = (self.capacity.max(count) - 1).max(1) as f32;
        let at = libm::roundf(x as f32 / width as f32 * steps) as usize;
        let missing = self.capacity.max(count) - count;
        at.checked_sub(missing).map(|i| i.min(count - 1))
    }

    fn line(&self, values: &[f32], plot: Rect, top: f32) -> Vec<(f32, f32)> {
        let points = values.iter().enumerate().map(|(i, &v)| {
            let share = (v / top).clamp(0.0, 1.0);
            // Half of the line width stays inside at both ends.
            let height = (plot.h - 2) as f32;
            (
                plot.x as f32 + self.place(i, values.len()) * plot.w as f32,
                plot.bottom() as f32 - 1.0 - share * height,
            )
        });
        let points: Vec<(f32, f32)> = points.collect();
        if points.len() <= 2 * plot.w.max(1) as usize {
            return points;
        }
        // More values than pixels: lowest and highest of every column.
        let mut reduced: Vec<(f32, f32)> = Vec::with_capacity(2 * plot.w as usize);
        for column in points.chunk_by(|a, b| a.0 as i32 == b.0 as i32) {
            let (low, high) = column.iter().fold((f32::MAX, f32::MIN), |(low, high), p| {
                (low.min(p.1), high.max(p.1))
            });
            reduced.extend([(column[0].0, high), (column[0].0, low)]);
        }
        reduced
    }

    fn paint_axis(&self, plot: Rect, top: f32, cx: &mut PaintCx<'_>) {
        let line = cx.theme().scale.hairline();
        let style = cx.style(TextRole::Small).features(Features::TABULAR);
        for (share, value) in [(0.0, top), (0.5, top / 2.0), (1.0, 0.0)] {
            let base = share == 1.0;
            if self.says_values() && !base {
                continue;
            }
            let y = plot.y + ((plot.h - line) as f32 * share) as i32;
            let tone = if base { Tone::LineStrong } else { Tone::Line };
            cx.fill(Rect::new(plot.x, y, plot.w, line), cx.color(tone));
            if !self.says_values() && (share != 0.5 || plot.h >= cx.px(64)) {
                let height = style.line_height;
                let left = plot.right() + cx.px(8);
                let place = Rect::from_edges(left, y - height / 2, cx.size().w, y + height / 2);
                let label = (self.format)(value);
                cx.label_styled(&label, &style, Tone::TextSecondary, place, Align::End);
            }
        }
    }

    fn paint_legend(&self, cx: &mut PaintCx<'_>) {
        let Some((second, _)) = &self.second else {
            return;
        };
        let style = cx.style(TextRole::Small);
        let mut x = 0;
        for (name, tone) in [(&self.name, Tone::Accent), (second, Tone::TextDisabled)] {
            let layout = cx.text(name, &style, &LayoutOptions::label(cx.size().w as f32));
            let mark = Rect::new(x, (layout.height() - cx.px(2)) / 2, cx.px(12), cx.px(2));
            cx.fill(mark, cx.color(tone));
            x += cx.px(18);
            cx.draw_text(&layout, x, 0, cx.color(Tone::TextSecondary));
            x += layout.width() + cx.px(16);
        }
    }

    fn paint_curve(&self, plot: Rect, top: f32, cx: &mut PaintCx<'_>) {
        let width = cx.px(if self.form == Form::Spark { 1 } else { 2 }) as f32;
        let accent = cx.color(Tone::Accent);
        if let Some((_, second)) = &self.second {
            let line = self.line(second, plot, top);
            cx.polyline(&line, width, cx.color(Tone::TextDisabled));
        }
        let line = self.line(&self.values, plot, top);
        if let (Some(first), Some(last)) = (line.first(), line.last()) {
            let bottom = plot.bottom() as f32;
            let mut area = line.clone();
            area.extend([(last.0, bottom), (first.0, bottom)]);
            cx.polygon(
                &area,
                accent.with_alpha(if self.form == Form::Spark { 40 } else { 36 }),
            );
        }
        cx.polyline(&line, width, accent);
    }

    fn paint_bars(&self, plot: Rect, top: f32, hovered: Option<usize>, cx: &mut PaintCx<'_>) {
        let count = self.values.len() as i32;
        let small = cx.style(TextRole::Small).features(Features::TABULAR);
        for (i, &value) in self.values.iter().enumerate() {
            let i = i as i32;
            let (left, right) = (plot.w * i / count, plot.w * (i + 1) / count);
            let slot = right - left;
            let width = (slot - cx.px(2)).min(cx.px(32)).max(1);
            let height = (plot.h as f32 * (value / top).clamp(0.0, 1.0) + 0.5) as i32;
            let x = plot.x + left + (slot - width) / 2;
            let bar = Rect::new(x, plot.bottom() - height, width, height);
            // The cut of the controls marks the end of a bar.
            let cut = cx.px(4).min(width / 3).min(height);
            let on = hovered == Some(i as usize);
            let accent = cx.color(if on { Tone::AccentText } else { Tone::Accent });
            cx.shape(bar, Chamfer::window(cut), accent, None);
            if let Some(label) = self.labels.get(i as usize) {
                let tone = if on { Tone::Text } else { Tone::TextSecondary };
                let place = Rect::new(plot.x + left, plot.bottom() + cx.px(4), slot, cx.px(18));
                cx.label(label, TextRole::Small, tone, place, Align::Center);
            }
            // Otherwise the pointer asks for the value.
            if on || self.says_values() {
                let label = (self.format)(value);
                let place = Rect::new(
                    plot.x + left - slot,
                    bar.y - small.line_height,
                    3 * slot,
                    small.line_height,
                );
                cx.label_styled(&label, &small, Tone::Text, place, Align::Center);
            }
        }
    }

    /// Line, point and text for the value below the pointer.
    fn paint_reading(&self, plot: Rect, top: f32, index: usize, cx: &mut PaintCx<'_>) {
        let Some(&value) = self.values.get(index) else {
            return;
        };
        let x = plot.x + (self.place(index, self.values.len()) * plot.w as f32) as i32;
        let line = cx.theme().scale.hairline();
        let share = (value / top).clamp(0.0, 1.0);
        let y = plot.bottom() as f32 - 1.0 - share * (plot.h - 2) as f32;
        cx.fill(
            Rect::new(x.min(plot.right() - line), plot.y, line, plot.h),
            cx.color(Tone::LineStrong),
        );
        let center = Point::new(x as f32, y);
        cx.diamond(center, cx.px(6) as f32, cx.color(Tone::Surface));
        cx.diamond(center, cx.px(4) as f32, cx.color(Tone::Accent));

        let mut rows: Vec<(String, Tone)> = Vec::new();
        if let Some(describe) = &self.describe {
            rows.push((describe(index), Tone::TextSecondary));
        }
        let named = |name: &str, value: f32| {
            let value = (self.format)(value);
            if name.is_empty() {
                value
            } else {
                alloc::format!("{name}  {value}")
            }
        };
        rows.push((named(&self.name, value), Tone::Text));
        if let Some((name, second)) = &self.second {
            let offset = second.len() as i64 - self.values.len() as i64;
            let at = usize::try_from(index as i64 + offset).ok();
            if let Some(&value) = at.and_then(|i| second.get(i)) {
                rows.push((named(name, value), Tone::TextSecondary));
            }
        }
        let style = cx.style(TextRole::Small).features(Features::TABULAR);
        let padding = cx.px(8);
        let widest = rows.iter().fold(0, |w, (text, _)| {
            w.max(cx.text(text, &style, &LayoutOptions::label(1e6)).width())
        });
        let (w, h) = (
            widest + 2 * padding,
            style.line_height * rows.len() as i32 + padding,
        );
        let gap = cx.px(10);
        let right = x + gap + w <= plot.right();
        let left = if right { x + gap } else { (x - gap - w).max(0) };
        let panel = Rect::new(left, plot.y + cx.px(4), w, h);
        let edge = (cx.color(Tone::LineStrong), line);
        cx.shape(panel, Chamfer::NONE, cx.color(Tone::Raised), Some(edge));
        for (i, (text, tone)) in rows.iter().enumerate() {
            let y = panel.y + padding / 2 + i as i32 * style.line_height;
            let row = Rect::new(panel.x + padding, y, widest + 1, style.line_height);
            cx.label_styled(text, &style, *tone, row, Align::Start);
        }
    }
}

#[derive(Default)]
pub struct ChartState {
    /// Value below the pointer.
    hovered: Option<usize>,
    /// Width of the plot when it was painted last.
    width: core::cell::Cell<i32>,
}

impl<M: 'static> Widget<M> for Chart {
    type State = ChartState;

    fn update(&self, _: &Self, state: &mut ChartState, _: &mut UpdateCx<'_>) -> bool {
        state.hovered = state.hovered.filter(|i| *i < self.values.len());
        false
    }

    fn layout(
        &self,
        _: &mut ChartState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let (w, h) = match self.form {
            Form::Spark => (cx.px(96), cx.px(24)),
            _ => (limits.full_width(cx.px(320)), cx.px(140)),
        };
        limits.fit(w, h)
    }

    fn paint(&self, state: &ChartState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let gutter = self.gutter(cx);
        let plot = self.plot(cx.size(), gutter, |v| cx.px(v));
        if plot.w < 2 || plot.h < 2 {
            return;
        }
        let top = self.top();
        if self.form != Form::Spark {
            self.paint_legend(cx);
            self.paint_axis(plot, top, cx);
        }
        if self.values.is_empty() {
            if self.form != Form::Spark {
                let text = Texts::new(cx.locale()).no_data();
                cx.label(
                    text,
                    TextRole::Body,
                    Tone::TextSecondary,
                    plot,
                    Align::Center,
                );
            }
            return;
        }
        let hovered = state.hovered.filter(|_| cx.is_hovered());
        state.width.set(plot.w);
        match self.form {
            Form::Bars => self.paint_bars(plot, top, hovered, cx),
            _ => self.paint_curve(plot, top, cx),
        }
        if let Some(index) = hovered.filter(|_| self.form == Form::Area) {
            self.paint_reading(plot, top, index, cx);
        }
    }

    fn event(
        &self,
        state: &mut ChartState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        if let Event::Pointer(p) = event
            && p.action == PointerAction::Move
        {
            let near = self.nearest(p.x, state.width.get());
            if near != state.hovered {
                state.hovered = near;
                cx.repaint();
            }
        }
    }

    fn takes_pointer(&self) -> bool {
        self.form != Form::Spark
    }

    fn semantics(&self, _: &ChartState) -> Option<Semantics> {
        let last = self.values.last().map(|v| (self.format)(*v));
        Some(Semantics::new(Role::Chart, self.name.as_str()).value(last.unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_ends_at_round_numbers() {
        for (value, end) in [
            (0.0, 1.0),
            (3.1, 4.0),
            (100.0, 100.0),
            (101.0, 200.0),
            (0.07, 0.08),
        ] {
            assert!(
                (round_up(value) - end).abs() < 1e-4,
                "{value}: {}",
                round_up(value)
            );
        }
        assert_eq!(round_up(f32::NAN), 1.0);
    }

    #[test]
    fn pointer_finds_the_nearest_value() {
        let chart = area_chart([1.0, 2.0, 3.0]).capacity(5);
        assert_eq!(chart.nearest(0, 400), None);
        assert_eq!(chart.nearest(200, 400), Some(0));
        assert_eq!(chart.nearest(290, 400), Some(1));
        assert_eq!(chart.nearest(400, 400), Some(2));
        let bars = bar_chart([1.0, 2.0]);
        assert_eq!(
            (bars.nearest(49, 100), bars.nearest(50, 100)),
            (Some(0), Some(1))
        );
    }

    #[test]
    fn many_values_keep_their_peaks() {
        let mut values = alloc::vec![0.0f32; 10_000];
        values[5000] = 1.0;
        let chart = area_chart(values).max(1.0);
        let plot = Rect::new(0, 0, 100, 50);
        let line = chart.line(&chart.values, plot, 1.0);
        assert!(line.len() <= 202);
        assert_eq!(line.iter().fold(50.0f32, |a, p| a.min(p.1)), 1.0);
    }
}
