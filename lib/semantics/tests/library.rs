//! Tokenizer, pieces, search and damaged files, with a model made here.

use synordel_semantics::{
    Index, MAX_PIECE, MAX_PIECES, Model, Token, Vector, build, pieces, similarity,
};

/// Three topics as the axes of the space.
const VOCABULARY: [(&str, f32, [f32; 3]); 12] = [
    ("▁", -4.0, [0.0, 0.0, 0.0]),
    ("▁garden", -3.0, [2.0, 0.1, 0.0]),
    ("▁plant", -3.0, [1.5, 0.0, 0.1]),
    ("ing", -2.0, [0.0, 0.0, 0.0]),
    ("▁tax", -3.0, [0.0, 2.0, 0.0]),
    ("▁money", -3.0, [0.1, 1.5, 0.0]),
    ("▁bike", -3.0, [0.0, 0.0, 2.0]),
    ("▁brake", -3.0, [0.0, 0.1, 1.5]),
    ("▁.", -2.0, [0.0, 0.0, 0.0]),
    ("s", -5.0, [0.0, 0.0, 0.0]),
    ("▁gar", -6.0, [0.0, 0.0, 1.0]),
    ("den", -6.0, [0.0, 0.0, 1.0]),
];

fn bytes() -> Vec<u8> {
    let tokens = VOCABULARY
        .iter()
        .map(|(text, score, vector)| Token {
            text,
            score: *score,
            vector,
        })
        .collect();
    build(3, -6.0, &[], tokens).unwrap()
}

fn tokens<'a>(model: &Model<'a>, text: &str) -> Vec<&'a str> {
    model
        .tokenize(text)
        .into_iter()
        .map(|t| model.token(t))
        .collect()
}

#[test]
fn takes_the_most_probable_split_and_leaves_unknown_characters_out() {
    let bytes = bytes();
    let model = Model::load(&bytes).unwrap();
    // One token beats two, though both spell the word.
    assert_eq!(tokens(&model, "garden"), ["▁garden"]);
    assert_eq!(
        tokens(&model, "  planting\t\ntaxs.  "),
        ["▁plant", "ing", "▁tax", "s", "▁."]
    );
    assert_eq!(tokens(&model, "庭 bike"), ["▁", "▁bike"]);
    assert_eq!(tokens(&model, ""), [""; 0]);
    assert_eq!(model.embed("庭園"), None);
    assert_eq!(model.embed(""), None);
}

#[test]
fn building_does_not_depend_on_the_order() {
    let mut tokens: Vec<Token> = VOCABULARY
        .iter()
        .map(|(text, score, vector)| Token {
            text,
            score: *score,
            vector,
        })
        .collect();
    tokens.reverse();
    assert_eq!(build(3, -6.0, &[], tokens).unwrap(), bytes());
    assert_eq!(build(3, -6.0, &[], Vec::new()), None);
    let short = Token {
        text: "a",
        score: 0.0,
        vector: &[1.0],
    };
    assert_eq!(build(3, -6.0, &[], vec![short]), None);
}

#[test]
fn finds_the_object_by_its_closest_sentence() {
    let bytes = bytes();
    let model = Model::load(&bytes).unwrap();
    let balcony = "Saturday\nBike brake. Plant the garden in April. Money.";
    let mut index = Index::new(&model);
    index.insert(&model, 1, balcony);
    index.insert(&model, 2, "tax money");
    index.insert(&model, 3, "bike");
    index.insert(&model, 4, "庭");
    assert_eq!(index.len(), 3);

    let query = model.embed("planting").unwrap();
    let hits = index.search(&query, 0.8, 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].key, 1);
    assert_eq!(
        &balcony[hits[0].piece.clone()],
        "Plant the garden in April."
    );

    // Without a threshold everything is ranked; the limit holds.
    let all = index.search(&query, -1.0, 5);
    assert_eq!(all.iter().map(|h| h.key).collect::<Vec<_>>(), [1, 3, 2]);
    assert_eq!(index.search(&query, -1.0, 2).len(), 2);

    // Replaced and removed objects leave nothing behind, the others stay.
    index.insert(&model, 1, "tax");
    assert!(index.search(&query, 0.8, 5).is_empty());
    index.insert(&model, 1, balcony);
    index.remove(&2);
    index.remove(&9);
    assert_eq!(index.len(), 2);
    let hits = index.search(&model.embed("bike").unwrap(), 0.8, 5);
    assert_eq!(hits.iter().map(|h| h.key).collect::<Vec<_>>(), [3, 1]);
    assert_eq!(&balcony[hits[1].piece.clone()], "Bike brake.");
}

#[test]
fn an_object_cannot_grow_the_index_without_end() {
    let bytes = bytes();
    let model = Model::load(&bytes).unwrap();
    let mut text = "tax\n".repeat(MAX_PIECES);
    text.push_str("bike\n");
    let mut index = Index::new(&model);
    index.insert(&model, 1, &text);
    assert!(
        index
            .search(&model.embed("bike").unwrap(), 0.5, 5)
            .is_empty()
    );
}

#[test]
fn a_query_of_another_model_finds_nothing() {
    let bytes = bytes();
    let model = Model::load(&bytes).unwrap();
    let mut index = Index::new(&model);
    index.insert(&model, 1, "tax");
    let other = Vector::normalised(&[1.0, 0.0]).unwrap();
    assert!(index.search(&other, -1.0, 5).is_empty());
}

#[test]
fn vectors_without_a_direction_are_none() {
    assert_eq!(Vector::normalised(&[0.0, 0.0]), None);
    assert_eq!(Vector::normalised(&[f32::INFINITY, 1.0]), None);
    assert_eq!(Vector::normalised(&[f32::NAN]), None);
    let v = Vector::normalised(&[3.0, 4.0]).unwrap();
    assert!((similarity(&v, &v) - 1.0).abs() < 1e-3);
}

fn texts(text: &str) -> Vec<&str> {
    pieces(text).into_iter().map(|r| &text[r]).collect()
}

#[test]
fn cuts_at_lines_and_sentences() {
    assert_eq!(
        texts("Plan\n\n  [ ] Erde kaufen. Dann säen!  Fertig?\n---\n"),
        ["Plan", "[ ] Erde kaufen.", "Dann säen!", "Fertig?"]
    );
    assert_eq!(texts("Am 3. Mai z. B. früh."), ["Am 3. Mai z. B. früh."]);
    assert_eq!(texts(" \n - \n"), [""; 0]);
    let long = "Wort ".repeat(200);
    let cut = texts(&long);
    assert!(
        cut.len() > 1
            && cut
                .iter()
                .all(|p| p.len() <= MAX_PIECE && p.ends_with("Wort"))
    );
    // No space at all, and characters of several bytes.
    let solid = "ä".repeat(1000);
    assert_eq!(texts(&solid).concat(), solid);
}

#[test]
fn a_damaged_file_is_refused_or_harmless() {
    let good = bytes();
    assert!(Model::load(&[]).is_err());
    assert!(Model::load(b"not a model at all, not even close").is_err());
    for length in 0..good.len() {
        assert!(Model::load(&good[..length]).is_err(), "cut at {length}");
    }
    let mut longer = good.clone();
    longer.push(0);
    assert!(Model::load(&longer).is_err());
    // Every byte changed in every way: refused, or it works without panic.
    for at in 0..good.len() {
        for value in 0..=255 {
            let mut bad = good.clone();
            bad[at] = value;
            if let Ok(model) = Model::load(&bad) {
                let mut index = Index::new(&model);
                index.insert(&model, 1, "planting the garden. tax 庭");
                if let Some(query) = model.embed("garden bike") {
                    index.search(&query, -1.0, 3);
                }
            }
        }
    }
}

/// A damaged character map passes the loader as long as its parts fit; the
/// walk through it must stay inside.
#[test]
fn a_damaged_character_map_is_harmless() {
    let mut state = 1u64;
    let mut random = move || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 33) as u32
    };
    for _ in 0..2000 {
        let units = 1 + random() % 300;
        let mut map = (units * 4).to_le_bytes().to_vec();
        for _ in 0..units {
            // Small offsets and matching labels, so that the walk goes on.
            let unit = ((random() % 64) << 10) | ((random() & 1) << 8) | (random() % 128);
            map.extend_from_slice(&unit.to_le_bytes());
        }
        map.extend((0..32).map(|_| random() as u8));
        let vector = [1.0];
        let token = Token {
            text: "a",
            score: -1.0,
            vector: &vector,
        };
        let bytes = build(1, -1.0, &map, vec![token]).unwrap();
        Model::load(&bytes)
            .unwrap()
            .tokenize("abc def äöü 😀 \u{1}");
    }
}

/// 5,000 objects within 20 ms on one processor. The best of ten runs, so that
/// a busy machine does not decide.
#[test]
fn searches_5000_objects_in_time() {
    const DIMENSIONS: usize = 256;
    let vectors: Vec<Vec<f32>> = (0..64)
        .map(|n| {
            (0..DIMENSIONS)
                .map(|d| ((n * 31 + d * 7) % 23) as f32 - 11.0)
                .collect()
        })
        .collect();
    let names: Vec<String> = (0..64).map(|n| format!("▁w{n}")).collect();
    let tokens = names
        .iter()
        .zip(&vectors)
        .map(|(text, vector)| Token {
            text,
            score: -1.0,
            vector,
        })
        .collect();
    let bytes = build(DIMENSIONS, -1.0, &[], tokens).unwrap();
    let model = Model::load(&bytes).unwrap();
    let mut index = Index::new(&model);
    for key in 0..5000u32 {
        // Eight sentences each: a long note.
        let text: String = (0..8).map(|n| format!("w{}\n", (key + n) % 64)).collect();
        index.insert(&model, key, &text);
    }
    assert_eq!(index.len(), 5000);
    let query = model.embed("w3").unwrap();
    let best = (0..10)
        .map(|_| {
            let start = std::time::Instant::now();
            let hits = index.search(&query, 0.0, 5);
            assert_eq!(hits.len(), 5);
            start.elapsed()
        })
        .min()
        .unwrap();
    println!("5000 objects, 40000 pieces: {best:?}");
    assert!(best.as_millis() < 20, "{best:?}");
}
