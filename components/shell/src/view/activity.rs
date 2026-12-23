//! What was done, by whom, and the way back: the log of the action service.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::Actions;
use synordel_appkit::contracts::actions::actions::AuditEntry;
use synordel_appkit::contracts::common::Origin;
use synordel_appkit::ui::*;

use super::popover::Message;
use super::stage::Message as Outer;
use crate::shell::Shell;
use crate::state::{Opening, State};
use crate::texts::Texts;

pub const WIDTH: i32 = 420;
const ENTRIES: u32 = 40;
const ROWS: i32 = 8;

/// The newest entries of the log.
pub async fn read(shell: &Shell) -> Option<Vec<AuditEntry>> {
    let code = shell.locale().language.code();
    let read = |actions: <Actions as synordel_idl::Contract>::Client| async move {
        let _ = actions.set_locale(code);
        actions.audit(ENTRIES).await
    };
    shell.links.actions.call(read).await.ok()
}

pub fn view(log: &Option<Rc<Vec<AuditEntry>>>, state: &State, cx: &Cx) -> Element<Outer> {
    let t = Texts::new(cx.locale);
    let jobs = state.jobs.iter().map(|job| {
        row![
            working().element().width(24),
            text(job.text.as_str()).max_lines(2)
        ]
        .gap(12)
        .padding_xy(16, 8)
    });
    let requests = state.requests.iter().map(|request| {
        let ask = Outer::Open(Opening::Consent(request.clone()));
        row![
            icon("agent").tone(Tone::Warning),
            col![
                text(request.preview.as_str()).max_lines(2),
                text(t.activity_asks(&request.holder)).secondary(),
            ]
            .element()
            .grow(1),
            button(t.activity_look()).compact().on_press(ask),
        ]
        .gap(12)
        .padding_xy(16, 8)
    });
    let now = column(jobs.chain(requests));
    let heading = text(t.activity_title())
        .role(TextRole::Heading)
        .padding_each(16, 12, 16, 8);
    let list: Element<Outer> = match log {
        None => row![working().element().width(40)].padding(16),
        Some(log) if log.is_empty() => text(t.activity_empty())
            .tone(Tone::TextSecondary)
            .wrap()
            .padding_each(16, 0, 16, 16),
        Some(log) => {
            let rows = log.iter().map(|entry| view_entry(entry, state, cx, &t));
            scroll(column(rows))
                .element()
                .max_height(ROWS * 52)
                .padding_each(0, 0, 0, 8)
        }
    };
    let is_busy = !state.jobs.is_empty() || !state.requests.is_empty();
    let now = is_busy.then(|| col![now, divider()]);
    col![].push_some(now).push(heading).push(list).width(WIDTH)
}

fn view_entry(entry: &AuditEntry, state: &State, cx: &Cx, t: &Texts) -> Element<Outer> {
    let action = state.actions.iter().find(|a| a.id == entry.action);
    let name = action.map_or("action", |action| action.icon.as_str());
    let (name, tone) = match (entry.allowed, entry.undone) {
        (false, _) => ("lock", Tone::Warning),
        (_, true) => ("undo", Tone::TextDisabled),
        _ => (name, Tone::TextSecondary),
    };
    // Who did it matters when it was not the user.
    let who = match entry.origin {
        Origin::User => String::new(),
        _ => {
            let label = state
                .component(&entry.holder)
                .map(|info| info.label.as_str());
            let mut who = String::from(label.unwrap_or(&entry.holder));
            who.push_str(" · ");
            who
        }
    };
    let mut detail = who + &cx.locale.relative(entry.time, cx.now);
    if entry.undone {
        detail.push_str(" · ");
        detail.push_str(t.activity_undone());
    } else if !entry.allowed {
        detail.push_str(" · ");
        detail.push_str(t.activity_refused());
    }
    let text_tone = if entry.undone {
        Tone::TextSecondary
    } else {
        Tone::Text
    };
    let token = entry.undo;
    let undo = (token != 0).then(|| {
        icon_button("undo", t.answer_undo())
            .compact()
            .on_press(Outer::Popover(Message::Undo(token)))
    });
    row![
        icon(name).tone(tone),
        col![
            text(entry.summary.as_str()).tone(text_tone).max_lines(1),
            text(detail).secondary(),
        ]
        .element()
        .grow(1),
    ]
    .push_some(undo)
    .gap(12)
    .padding_xy(16, 0)
    .height(48)
}
