//! The generated catalogue as a component uses it.

use synordel_i18n::{Language, Locale};

synordel_i18n::catalogue!(pub Words, "tests/words");

#[test]
fn texts_in_both_languages() {
    let de = Words::new(Locale::from_tag("de-AT"));
    let en = Words::new(Locale::from_tag("fr"));
    assert_eq!((de.title(), en.title()), ("Notizen", "Notes"));
    assert_eq!(de.r#type(), "Typ");
    assert_eq!((de.menu_copy(), en.menu_copy()), ("Kopieren", "Copy"));
    assert_eq!(de.greeting("Ada"), "Hallo Ada, {ok}");
    let used = de
        .used(1_500_000, 4_000_000_000, 0.25)
        .replace('\u{a0}', " ");
    assert_eq!(used, "1,5 MB von 4,0 GB frei (25 %)");
}

#[test]
fn plurals() {
    let de = Words::new(Locale::new(Language::German));
    let en = Words::new(Locale::new(Language::English));
    assert_eq!(de.objects(0, "Haus"), "Keine Objekte");
    assert_eq!(de.objects(1, "Haus"), "Ein Objekt in Haus");
    assert_eq!(de.objects(12_345, "Haus"), "12.345 Objekte in Haus");
    assert_eq!(en.objects(0, "home"), "0 objects in home");
    assert_eq!(en.objects(1, "home"), "1 object in home");
}
