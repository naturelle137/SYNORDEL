//! The model of the search by meaning, made from a pinned original: cut to
//! the tokens German and English are written with and quantised to bytes.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::Value;
use synordel_semantics::{Model, Token, build};

use crate::paths;

const REPOSITORY: &str = "minishlab/potion-multilingual-128M";
const REVISION: &str = "73908c3438cf03b6a01bcb9611d62b23d0726f08";
/// Files of the original and their BLAKE3 checksums.
const FILES: [(&str, &str); 2] = [
    (
        "tokenizer.json",
        "b3d6fccbcd32ace4482accfe0a6118e8acb95ecb1bc1586d6bdf30169e983282",
    ),
    (
        "model.safetensors",
        "bfffe7401597affd16bfcb6da81f254758c847a1ffba24069a1a9af4ad461ca3",
    ),
];
/// The file may not be larger.
const LIMIT: usize = 64 << 20;

#[derive(clap::Args, Default)]
pub struct Options {
    /// Directory with the original files; missing ones are downloaded.
    /// Default: `~/.cache/synordel/models/<revision>`.
    #[arg(long)]
    source: Option<PathBuf>,
    /// The model file to write. Default: `target/synordel/meaning.synsem`.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Keep every token (to compare with the reference; far above the limit).
    #[arg(long)]
    all_tokens: bool,
}

pub fn model(options: &Options) -> Result<()> {
    let source = match &options.source {
        Some(directory) => directory.clone(),
        None => PathBuf::from(env::var_os("HOME").context("HOME is not set")?)
            .join(".cache/synordel/models")
            .join(REVISION),
    };
    let [tokenizer, weights] = FILES.map(|(name, checksum)| original(&source, name, checksum));
    let bytes = convert(&tokenizer?, &weights?, options.all_tokens)?;
    let model = Model::load(&bytes).map_err(|e| anyhow!("the written model: {e:?}"))?;
    ensure!(
        options.all_tokens || bytes.len() <= LIMIT,
        "the model has {} bytes, more than {LIMIT}",
        bytes.len()
    );
    let out = options
        .out
        .clone()
        .unwrap_or_else(|| paths::output().join("meaning.synsem"));
    if let Some(directory) = out.parent() {
        fs::create_dir_all(directory)?;
    }
    fs::write(&out, &bytes).with_context(|| format!("writing {}", out.display()))?;
    println!(
        "{}: {} tokens, {} dimensions, {} bytes, blake3 {}",
        out.display(),
        model.count(),
        model.dimensions(),
        bytes.len(),
        blake3::hash(&bytes).to_hex()
    );
    Ok(())
}

/// Reads a file of the original, downloading it first where it is missing.
fn original(directory: &Path, name: &str, checksum: &str) -> Result<Vec<u8>> {
    let path = directory.join(name);
    if !path.exists() {
        fs::create_dir_all(directory)?;
        let part = directory.join(format!("{name}.part"));
        let url = format!("https://huggingface.co/{REPOSITORY}/resolve/{REVISION}/{name}");
        let status = Command::new("curl")
            .args([
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--output",
            ])
            .arg(&part)
            .arg(&url)
            .status()
            .context("running curl")?;
        ensure!(status.success(), "could not download {url}");
        fs::rename(&part, &path)?;
    }
    let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        blake3::hash(&bytes).to_hex().as_str() == checksum,
        "{} is not the pinned file (checksum differs)",
        path.display()
    );
    Ok(bytes)
}

/// Whether German or English text is written with these characters.
fn kept(token: &str) -> bool {
    token
        .chars()
        .all(|c| matches!(c, ' '..='~') || "▁äöüÄÖÜßéèàêçñ„“”‚‘’–—…€°§·×²³½•→".contains(c))
}

fn convert(tokenizer: &[u8], weights: &[u8], all_tokens: bool) -> Result<Vec<u8>> {
    let tokenizer: Value = serde_json::from_slice(tokenizer).context("tokenizer.json")?;
    let charsmap = find(&tokenizer["normalizer"], "precompiled_charsmap")
        .and_then(Value::as_str)
        .context("tokenizer.json has no character map")?;
    let charsmap = base64(charsmap).context("the character map is not base64")?;
    let vocabulary = tokenizer["model"]["vocab"]
        .as_array()
        .context("tokenizer.json has no vocabulary")?;
    let specials: Vec<&str> = tokenizer["added_tokens"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["content"].as_str())
        .collect();

    let (dimensions, matrix) = matrix(weights, vocabulary.len())?;
    let values: Vec<f32> = matrix
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();

    let mut min_score = 0f32;
    let mut tokens = Vec::new();
    for (entry, vector) in vocabulary.iter().zip(values.chunks_exact(dimensions)) {
        let (Some(text), Some(score)) = (entry[0].as_str(), entry[1].as_f64()) else {
            bail!("an entry of the vocabulary is not a token with a score");
        };
        let score = score as f32;
        min_score = min_score.min(score);
        if !specials.contains(&text) && (all_tokens || kept(text)) {
            tokens.push(Token {
                text,
                score,
                vector,
            });
        }
    }
    build(dimensions, min_score, &charsmap, tokens).context("no model can be made of this")
}

/// The embedding matrix of a safetensors file.
fn matrix(file: &[u8], rows: usize) -> Result<(usize, &[u8])> {
    let (length, rest) = file.split_first_chunk::<8>().context("not safetensors")?;
    let (header, data) = rest
        .split_at_checked(u64::from_le_bytes(*length).try_into()?)
        .context("the header is cut off")?;
    let header: Value = serde_json::from_slice(header)?;
    let tensor = &header["embeddings"];
    ensure!(tensor["dtype"] == "F32", "the embeddings are not F32");
    ensure!(
        tensor["shape"][0].as_u64() == Some(rows as u64),
        "vocabulary and embeddings differ in size"
    );
    let dimensions = tensor["shape"][1].as_u64().context("shape")? as usize;
    let offset = |i: usize| tensor["data_offsets"][i].as_u64().map(|o| o as usize);
    let data = offset(0)
        .zip(offset(1))
        .and_then(|(from, to)| data.get(from..to))
        .context("the embeddings are cut off")?;
    ensure!(
        dimensions > 0 && Some(data.len()) == rows.checked_mul(dimensions * 4),
        "the embeddings have the wrong length"
    );
    Ok((dimensions, data))
}

/// The first value of this name anywhere below.
fn find<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(name)
            .or_else(|| map.values().find_map(|v| find(v, name))),
        Value::Array(items) => items.iter().find_map(|v| find(v, name)),
        _ => None,
    }
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut have) = (0u32, 0);
    for c in text.bytes().take_while(|c| *c != b'=') {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64() {
        assert_eq!(base64("U3lub3JkZWw=").unwrap(), b"Synordel");
        assert_eq!(base64("AAE/+w==").unwrap(), [0, 1, 63, 251]);
        assert_eq!(base64("a b"), None);
    }

    #[test]
    fn refuses_a_file_that_is_not_the_pinned_one() {
        let directory = env::temp_dir().join(format!("synordel-model-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("part"), b"something else").unwrap();
        let error = original(&directory, "part", FILES[0].1).unwrap_err();
        assert!(error.to_string().contains("not the pinned file"), "{error}");
        let checksum = blake3::hash(b"something else").to_hex();
        assert!(original(&directory, "part", &checksum).is_ok());
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn keeps_what_german_and_english_are_written_with() {
        for token in ["▁Garten", "▁Straße", "▁Café", "ing", "▁„", "2026"] {
            assert!(kept(token), "{token}");
        }
        for token in ["▁Łódź", "▁сад", "庭", "▁año\u{301}"] {
            assert!(!kept(token), "{token}");
        }
    }

    fn original_of(vocabulary: &str) -> (Vec<u8>, Vec<u8>) {
        let tokenizer = format!(
            r#"{{"added_tokens":[{{"content":"[UNK]"}}],
                "normalizer":{{"normalizers":[{{"precompiled_charsmap":""}}]}},
                "model":{{"vocab":{vocabulary}}}}}"#
        );
        let header = br#"{"embeddings":{"dtype":"F32","shape":[3,2],"data_offsets":[0,24]}}"#;
        let mut weights = (header.len() as u64).to_le_bytes().to_vec();
        weights.extend_from_slice(header);
        for value in [0.0f32, 0.0, 1.0, 0.0, 0.0, 2.0] {
            weights.extend_from_slice(&value.to_le_bytes());
        }
        (tokenizer.into_bytes(), weights)
    }

    #[test]
    fn leaves_out_special_and_foreign_tokens_the_same_way_every_time() {
        let (tokenizer, weights) =
            original_of(r#"[["[UNK]",-9.0],["▁garden",-1.0],["▁сад",-2.0]]"#);
        let bytes = convert(&tokenizer, &weights, false).unwrap();
        assert_eq!(bytes, convert(&tokenizer, &weights, false).unwrap());
        let model = Model::load(&bytes).unwrap();
        assert_eq!((model.count(), model.dimensions()), (1, 2));
        assert_eq!(model.token(0), "▁garden");
        let all = convert(&tokenizer, &weights, true).unwrap();
        assert_eq!(Model::load(&all).unwrap().count(), 2);
    }

    #[test]
    fn refuses_an_original_that_does_not_fit_together() {
        let (tokenizer, weights) = original_of(r#"[["a",-1.0]]"#);
        assert!(convert(&tokenizer, &weights, false).is_err());
    }
}
