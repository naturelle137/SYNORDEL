//! Names of places, relations and properties.

use alloc::string::String;

use synordel_appkit::contracts::common::{ObjectId, Origin};
use synordel_appkit::contracts::storage::Relation;
use synordel_i18n::Locale;

use crate::library::CONTAINS;
use crate::place::{Kind, Place};
use crate::space::ObjectSpace;
use crate::texts::Texts;

pub(crate) fn place_name(space: &ObjectSpace, place: Place, locale: Locale) -> String {
    let t = Texts::new(locale);
    match place {
        Place::All => t.place_all(),
        Place::Recent => t.place_recent(),
        Place::Tasks => t.place_tasks(),
        Place::Kind(Kind::Notes) => t.place_notes(),
        Place::Kind(Kind::Pictures) => t.place_pictures(),
        Place::Kind(Kind::Others) => t.place_others(),
        Place::Kind(Kind::Internal) => t.place_internal(),
        Place::Recovery => t.place_recovery(),
        Place::Exchange => t.place_exchange(),
        Place::In(id) => {
            let library = space.library.as_deref();
            let info = library.and_then(|library| library.get(&id));
            return info.map_or_else(|| t.place_all().into(), |info| info.name.clone());
        }
    }
    .into()
}

pub(super) fn place_icon(place: Place) -> &'static str {
    match place {
        Place::All => "object-space",
        Place::Recent => "clock",
        Place::Tasks => "check",
        Place::Kind(Kind::Notes) => "note",
        Place::Kind(Kind::Pictures) => "image",
        Place::Kind(Kind::Others) => "object",
        Place::Kind(Kind::Internal) => "component",
        Place::Recovery => "recovery",
        Place::Exchange => "remote-resource",
        Place::In(_) => "collection",
    }
}

/// A relation seen from one of its ends: `entstanden aus`.
pub(super) fn relation_name(relation: &Relation, from: ObjectId, locale: Locale) -> String {
    synordel_appkit::relation_name(&relation.kind, relation.source == from, locale)
}

/// What the other end of a relation is for the object in the middle.
pub(super) fn role_name(relation: &Relation, middle: ObjectId, locale: Locale) -> String {
    let t = Texts::new(locale);
    let outward = relation.source == middle;
    match (relation.kind.as_str(), outward) {
        (CONTAINS, true) => t.role_inside().into(),
        (CONTAINS, false) => t.role_contains().into(),
        ("derived-from", true) => t.role_origin().into(),
        ("derived-from", false) => t.role_derived().into(),
        ("about", true) => t.role_subject().into(),
        ("about", false) => t.role_about().into(),
        ("mentions", true) => t.role_mentioned().into(),
        ("mentions", false) => t.role_mentioning().into(),
        (_, outward) => synordel_appkit::relation_name(&relation.kind, !outward, locale),
    }
}

/// Who says that it is so.
pub(super) fn relation_origin(relation: &Relation, locale: Locale) -> String {
    let t = Texts::new(locale);
    match (relation.origin, relation.confidence) {
        (Origin::User, _) => t.origin_user().into(),
        (Origin::System, 100..) => t.origin_system().into(),
        (Origin::Application, 100..) => t.origin_application().into(),
        (_, confidence) => t.origin_guess(locale.percent(f64::from(confidence.min(100)) / 100.0)),
    }
}

/// Whether nobody has stated it.
pub(super) fn is_guess(relation: &Relation) -> bool {
    relation.origin != Origin::User && relation.confidence < 100
}

/// From where something comes to what became of it, for lines.
pub(super) fn direction(relation: &Relation) -> (ObjectId, ObjectId) {
    match relation.kind == CONTAINS {
        true => (relation.source, relation.target),
        false => (relation.target, relation.source),
    }
}
