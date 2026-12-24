//! `catalogue!`: turns the message files of a component into a type with one
//! method per message, so that a missing translation, an unknown key or a
//! forgotten argument stops the build.

mod generate;
mod parse;

use std::path::{Path, PathBuf};

use proc_macro::{TokenStream, TokenTree};

/// Languages every catalogue must have, in the order of
/// `synordel_i18n::Language`.
const LANGUAGES: [&str; 2] = ["de", "en"];

/// `catalogue!(pub Text, "i18n");` reads `i18n/de.toml` and `i18n/en.toml`
/// next to the `Cargo.toml` of the crate. See `docs/ui-guide.md`.
#[proc_macro]
pub fn catalogue(input: TokenStream) -> TokenStream {
    let code = arguments(input)
        .and_then(|(visibility, name, folder)| expand(&visibility, &name, &folder))
        .unwrap_or_else(|message| format!("::core::compile_error!({message:?});"));
    code.parse().expect("the generator writes valid tokens")
}

fn arguments(input: TokenStream) -> Result<(String, String, String), String> {
    let usage = || String::from("expected `catalogue!(pub Text, \"folder\")`");
    let tokens: Vec<TokenTree> = input.into_iter().collect();
    let [
        front @ ..,
        TokenTree::Ident(name),
        TokenTree::Punct(comma),
        folder,
    ] = tokens.as_slice()
    else {
        return Err(usage());
    };
    if comma.as_char() != ',' {
        return Err(usage());
    }
    let folder = folder.to_string();
    let folder = folder
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .ok_or_else(usage)?;
    let visibility = front.iter().map(|t| t.to_string()).collect::<String>();
    Ok((visibility, name.to_string(), folder.to_string()))
}

fn expand(visibility: &str, name: &str, folder: &str) -> Result<String, String> {
    let root = std::env::var_os("CARGO_MANIFEST_DIR").ok_or("CARGO_MANIFEST_DIR is not set")?;
    let folder: PathBuf = Path::new(&root).join(folder);
    let mut catalogues = Vec::new();
    let mut code = String::new();
    for language in LANGUAGES {
        let path = folder.join(format!("{language}.toml"));
        let shown = path.display().to_string();
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{shown}: {e}"))?;
        let entries =
            parse::parse(&text).map_err(|(line, message)| format!("{shown}:{line}: {message}"))?;
        catalogues.push((shown.clone(), entries));
        // Makes cargo compile again when a translation changes.
        code.push_str(&format!(
            "const _: &[::core::primitive::u8] = ::core::include_bytes!({shown:?});\n"
        ));
    }
    code.push_str(&generate::generate(visibility, name, &catalogues)?);
    Ok(code)
}
