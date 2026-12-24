//! Objects as every application shows them.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::storage::{ObjectInfo, Query, StoreError, object_store};
use synordel_i18n::Locale;
use synordel_idl::CallError;
use synordel_ui::{Cx, Element, ElementExt, TextRole, Tone, icon, row, text};

use crate::texts::Texts;

/// Attempts to read a list that changes meanwhile.
const ATTEMPTS: usize = 5;

/// All objects that match, each once, however many messages that takes.
pub async fn query_all(
    store: &object_store::Client,
    query: &Query,
) -> Result<Vec<ObjectInfo>, CallError<StoreError>> {
    let mut attempts = 1;
    'read: loop {
        let mut found = Vec::new();
        let mut known = BTreeSet::new();
        let mut skip = 0;
        loop {
            let page = store.query_page(query, skip).await?;
            let is_last = !page.more || page.objects.is_empty();
            skip += page.objects.len() as u32;
            for object in page.objects {
                if known.insert(object.id) {
                    found.push(object);
                } else if attempts < ATTEMPTS {
                    // The newest are first: one has changed since the page
                    // before and moved there, so it is missing here.
                    attempts += 1;
                    continue 'read;
                }
            }
            if is_last {
                return Ok(found);
            }
        }
    }
}

/// Icon for a kind of object. More specific kinds come first.
pub fn glyph(kind: &str) -> &'static str {
    match kind {
        "text/note" => "note",
        "system/collection" => "collection",
        "system/context" => "context",
        "system/settings" => "configuration",
        "system/snapshot" => "snapshot",
        _ if kind.starts_with("text/") => "note",
        _ if kind.starts_with("image/") => "image",
        _ if kind.starts_with("audio/") => "sound",
        _ if kind.starts_with("console/") => "console",
        _ if kind.starts_with("agent/") => "agent",
        _ if kind.starts_with("system/") => "component",
        _ => "object",
    }
}

/// Name of a kind: `text/note` is a note.
pub fn kind_name(kind: &str, locale: Locale) -> &'static str {
    let t = Texts::new(locale);
    match kind {
        "text/note" => t.kind_note(),
        "system/collection" => t.kind_collection(),
        "system/context" => t.kind_context(),
        "system/settings" => t.kind_settings(),
        "console/history" => t.kind_history(),
        _ if kind.starts_with("text/") => t.kind_text(),
        _ if kind.starts_with("image/") => t.kind_image(),
        _ if kind.starts_with("audio/") => t.kind_sound(),
        _ if kind.starts_with("system/") => t.kind_system(),
        _ => t.kind_other(),
    }
}

/// A relation as one of its ends sees it: the one it goes out from, or the one
/// it leads to.
pub fn relation_name(kind: &str, outward: bool, locale: Locale) -> String {
    let t = Texts::new(locale);
    match (kind, outward) {
        ("contains", true) => t.relation_contains(),
        ("contains", false) => t.relation_inside(),
        ("derived-from", true) => t.relation_derived(),
        ("derived-from", false) => t.relation_origin(),
        ("about", true) => t.relation_about(),
        ("about", false) => t.relation_subject(),
        ("related", _) => t.relation_related(),
        (kind, true) => return kind.into(),
        (kind, false) => return t.relation_back(kind),
    }
    .into()
}

/// Name of the branch every object begins with.
pub const MAIN: &str = "main";

pub fn branch_name(name: &str, locale: Locale) -> String {
    match name {
        MAIN => Texts::new(locale).branch_main().into(),
        name => name.into(),
    }
}

/// Glyph and name of an object, for a cell or a heading.
pub fn object_name<M: Clone + 'static>(kind: &str, name: impl Into<String>) -> Element<M> {
    row![icon(glyph(kind)).two_tone(), text(name).element().grow(1)]
        .gap(8)
        .into()
}

/// One line for lists: glyph, name and how long ago the last change was.
pub fn object_row<M: Clone + 'static>(object: &ObjectInfo, cx: &Cx) -> Element<M> {
    row![
        icon(glyph(&object.kind)).two_tone(),
        text(object.name.as_str()).element().grow(1),
        text(cx.locale.relative(object.modified, cx.now))
            .role(TextRole::Small)
            .tone(Tone::TextSecondary)
            .element()
            .shrink(false),
    ]
    .gap(8)
    .into()
}
