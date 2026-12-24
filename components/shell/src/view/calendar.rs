//! The month below the clock.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::ui::gfx::Chamfer;
use synordel_appkit::ui::gfx::text::Align as TextAlign;
use synordel_appkit::ui::*;
use synordel_i18n::Locale;

use super::popover::Message;
use super::stage::Message as Outer;
use crate::texts::Texts;

const CELL: i32 = 34;
const DAY: i64 = 86_400_000_000_000;

/// Days since 1970 of a date.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let (year, month) = match month <= 2 {
        true => (year - 1, month + 9),
        false => (year, month - 3),
    };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * month + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The month `shift` months after the one of `now`, as year and month.
fn month_at(now: i64, shift: i32, locale: Locale) -> (i64, i64) {
    let today = locale.local(now);
    let month = today.year * 12 + i64::from(today.month) - 1 + i64::from(shift);
    (month.div_euclid(12), month.rem_euclid(12) + 1)
}

/// Day of the week of a day since 1970, 0 = Monday.
fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

/// Number of the week after ISO 8601, of the week that begins with `monday`.
fn week(monday: i64, locale: Locale) -> i64 {
    // The week belongs to the year of its Thursday.
    let thursday = monday + 3;
    let year = locale.local(thursday * DAY + DAY / 2).year;
    (thursday - days(year, 1, 1)) / 7 + 1
}

/// Six weeks from the Monday before the first of the month.
fn first_monday(year: i64, month: i64) -> i64 {
    let first = days(year, month, 1);
    first - weekday(first)
}

pub fn view(shift: i32, cx: &Cx) -> Element<Outer> {
    let locale = cx.locale;
    let t = Texts::new(locale);
    let (year, month) = month_at(cx.now, shift, locale);
    let today = locale.local(cx.now);
    let today = days(today.year, today.month.into(), today.day.into());
    let first = days(year, month, 1);
    let next = match month {
        12 => days(year + 1, 1, 1),
        _ => days(year, month + 1, 1),
    };
    // Noon is the same day in every zone of the system.
    let name = locale.date(first * DAY + DAY / 2);
    let name = name.split_once(' ').map_or(&*name, |(_day, month)| month);
    let move_by = |by: i32| Outer::Popover(Message::Month(shift + by));
    let head = row![
        text(name).role(TextRole::Heading).element().grow(1),
        icon_button("chevron-left", t.calendar_before())
            .compact()
            .on_press(move_by(-1)),
        icon_button("chevron-right", t.calendar_after())
            .compact()
            .on_press(move_by(1)),
    ]
    .gap(4)
    .padding_each(6, 0, 0, 8);
    let small = |content: String, height: i32| -> Element<Outer> {
        let paint = move |cx: &mut PaintCx<'_>| {
            let (role, tone) = (TextRole::Small, Tone::TextDisabled);
            cx.label(&content, role, tone, cx.area(), TextAlign::Center);
        };
        custom(paint).natural_size(CELL, height).into()
    };
    let monday = first_monday(year, month);
    let mut names: Vec<Element<Outer>> = Vec::from([small(t.calendar_week().into(), 22)]);
    names.extend((0..7).map(|day| {
        let name = locale.weekday((monday + day) * DAY + DAY / 2);
        small(name.chars().take(2).collect(), 22)
    }));
    let weeks = (0..6).map(|line| {
        let start = monday + line * 7;
        let number = small(locale.number(week(start, locale)), 30);
        let mut cells: Vec<Element<Outer>> = Vec::from([number]);
        cells.extend((start..start + 7).map(|day| {
            let label = locale.number(locale.local(day * DAY + DAY / 2).day.into());
            let inside = (first..next).contains(&day);
            cell(label, inside, day == today, weekday(day) > 4)
        }));
        row(cells).align_items(Align::Center).into()
    });
    let now = text(locale.weekday(cx.now)).tone(Tone::TextSecondary);
    let time = row![
        text(locale.time(cx.now)).role(TextRole::Title).tabular(),
        col![now, text(locale.date(cx.now)).role(TextRole::Label)],
    ]
    .gap(16)
    .padding_each(18, 14, 18, 14);
    let today = (shift != 0).then(|| {
        let back = Outer::Popover(Message::Month(0));
        row![
            spacer(),
            button(t.calendar_today()).compact().on_press(back),
            spacer()
        ]
        .padding_each(0, 8, 0, 0)
    });
    let month = col![head, row(names), column(weeks)]
        .push_some(today)
        .padding_each(12, 12, 12, 12);
    col![time, divider(), month].width(8 * CELL + 24)
}

fn cell(label: String, inside: bool, is_today: bool, is_weekend: bool) -> Element<Outer> {
    let paint = move |cx: &mut PaintCx<'_>| {
        let area = cx.area();
        if is_today {
            let cut = Chamfer::control(cx.px(5));
            let plate = area.inset(cx.px(2));
            cx.shape(plate, cut, cx.color(Tone::AccentFill), None);
        }
        let tone = match (is_today, inside, is_weekend) {
            (true, ..) => Tone::OnAccent,
            (_, false, _) => Tone::TextDisabled,
            (_, _, true) => Tone::TextSecondary,
            _ => Tone::Text,
        };
        let role = if is_today {
            TextRole::Strong
        } else {
            TextRole::Body
        };
        cx.label(&label, role, tone, area, TextAlign::Center);
    };
    custom(paint).natural_size(CELL, 30).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use synordel_i18n::{Language, Zone};

    const DE: Locale = Locale::new(Language::German).zone(Zone::CentralEurope);
    /// 23 December 2026, a Wednesday
    const NOW: i64 = 1_798_012_920_000_000_000;

    #[test]
    fn months_follow_each_other() {
        assert_eq!(month_at(NOW, 0, DE), (2026, 12));
        assert_eq!(month_at(NOW, 1, DE), (2027, 1));
        assert_eq!(month_at(NOW, -12, DE), (2025, 12));
        assert_eq!(weekday(days(2026, 12, 23)), 2);
        assert_eq!(first_monday(2026, 12), days(2026, 11, 30));
        // February 2027 begins with a Monday.
        assert_eq!(first_monday(2027, 2), days(2027, 2, 1));
    }

    #[test]
    fn weeks_are_those_of_iso_8601() {
        assert_eq!(week(days(2026, 12, 21), DE), 52);
        assert_eq!(week(days(2026, 12, 28), DE), 53);
        assert_eq!(week(days(2027, 1, 4), DE), 1);
        assert_eq!(week(days(2024, 12, 30), DE), 1);
        assert_eq!(week(days(2025, 12, 29), DE), 1);
    }
}
