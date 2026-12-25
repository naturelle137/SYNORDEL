//! The library against the reference implementation. Needs the model files,
//! which are not in git:
//!
//! ```text
//! cargo xtask model --out <dir>/meaning.synsem
//! cargo xtask model --all-tokens --out <dir>/meaning-all.synsem
//! SYNORDEL_MODELS=<dir> cargo test -p synordel-semantics --test reference -- --ignored
//! ```
//!
//! `reference.tsv` comes from `tools/semantics/reference.py`.

use synordel_semantics::{Model, Vector, similarity};

/// Least cosine similarity to the embedding of the reference.
const TOLERANCE: f32 = 0.999;

fn file(name: &str) -> Vec<u8> {
    let directory = std::env::var("SYNORDEL_MODELS").expect("SYNORDEL_MODELS");
    // Cargo runs tests in the directory of the package.
    std::fs::read(std::path::Path::new(&directory).join(name)).expect(name)
}

#[test]
#[ignore = "needs the model files"]
fn equals_the_reference_implementation() {
    let all = file("meaning-all.synsem");
    let all = Model::load(&all).unwrap();
    let cut = file("meaning.synsem");
    let cut = Model::load(&cut).unwrap();
    let (mut texts, mut compared_cut, mut least) = (0, 0, 1f32);
    for line in include_str!("reference.tsv").lines() {
        let mut fields = line.split('\t');
        let text: String = fields
            .next()
            .unwrap()
            .split_whitespace()
            .map(|c| char::from_u32(u32::from_str_radix(c, 16).unwrap()).unwrap())
            .collect();
        // No token holds a space: the tokenizer writes `▁`.
        let tokens: Vec<&str> = fields.next().unwrap().split_whitespace().collect();
        let values: Vec<f32> = fields
            .next()
            .unwrap()
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let ours: Vec<&str> = all
            .tokenize(&text)
            .into_iter()
            .map(|t| all.token(t))
            .collect();
        assert_eq!(ours, tokens, "{text:?}");
        let Some(expected) = Vector::normalised(&values) else {
            assert_eq!(all.embed(&text), None, "{text:?}");
            continue;
        };
        texts += 1;
        let score = similarity(&all.embed(&text).unwrap(), &expected);
        assert!(score >= TOLERANCE, "{score} {text:?}");
        least = least.min(score);
        let in_cut: Vec<&str> = cut
            .tokenize(&text)
            .into_iter()
            .map(|t| cut.token(t))
            .collect();
        if in_cut == tokens {
            compared_cut += 1;
            let score = similarity(&cut.embed(&text).unwrap(), &expected);
            assert!(score >= TOLERANCE, "cut {score} {text:?}");
        }
    }
    println!("{texts} texts, least similarity {least}; {compared_cut} unchanged by the cut");
    assert!(texts >= 16 && compared_cut >= 10, "{texts} {compared_cut}");
}
