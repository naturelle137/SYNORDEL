//! Procedural macros of Synordel components.

use std::path::Path;

use proc_macro::{Delimiter, TokenStream, TokenTree};

/// Expands a contract file to Rust items: `contract!("storage.sidl");`
///
/// The file is searched in `$SYNORDEL_CONTRACTS_DIR`, else in the nearest
/// `contracts/` directory above the crate. Crates use the types of
/// `synordel-contracts`, which expands all system contracts once; a component
/// calls this macro itself only for contracts nobody else speaks.
#[proc_macro]
pub fn contract(input: TokenStream) -> TokenStream {
    let expanded = file_name(input).and_then(|name| expand(&name));
    let source = expanded.unwrap_or_else(|message| format!("::core::compile_error!({message:?});"));
    source
        .parse()
        .expect("the contract compiler writes valid tokens")
}

/// Marks the main function of a component:
///
/// ```ignore
/// #[synordel_rt::main]
/// async fn main(startup: Startup) { … }
/// ```
#[proc_macro_attribute]
pub fn main(_: TokenStream, item: TokenStream) -> TokenStream {
    let mut tokens = item.clone().into_iter();
    let name = tokens
        .by_ref()
        .find(|token| matches!(token, TokenTree::Ident(word) if word.to_string() == "fn"))
        .and_then(|_| tokens.next());
    let Some(TokenTree::Ident(name)) = name else {
        return "::core::compile_error!(\"`main` belongs on a function\");"
            .parse()
            .expect("valid tokens");
    };
    // Renamed because a host program needs the name `main` itself.
    let hidden = "__synordel_component_main";
    let renamed = rename(item, &name.to_string(), hidden);
    let entry: TokenStream = format!("::synordel_rt::component_main!({hidden});")
        .parse()
        .expect("valid tokens");
    TokenStream::from_iter([renamed, entry])
}

/// Replaces the function's name; its body stays untouched.
fn rename(item: TokenStream, from: &str, to: &str) -> TokenStream {
    let mut previous_is_fn = false;
    item.into_iter()
        .map(|token| {
            let TokenTree::Ident(word) = &token else {
                return token;
            };
            let word_text = word.to_string();
            let is_name = previous_is_fn && word_text == from;
            previous_is_fn = word_text == "fn";
            if is_name {
                TokenTree::Ident(proc_macro::Ident::new(to, word.span()))
            } else {
                token
            }
        })
        .collect()
}

fn file_name(input: TokenStream) -> Result<String, String> {
    let mut tokens = input.into_iter();
    // A literal passed on by another macro arrives in an invisible group.
    if let Some(TokenTree::Group(group)) = tokens.clone().next()
        && group.delimiter() == Delimiter::None
    {
        return file_name(group.stream());
    }
    if let (Some(TokenTree::Literal(literal)), None) = (tokens.next(), tokens.next()) {
        let text = literal.to_string();
        if let Some(name) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
            return Ok(name.to_string());
        }
    }
    Err("expected a file name such as \"block.sidl\"".into())
}

fn expand(name: &str) -> Result<String, String> {
    let directory = match std::env::var_os("SYNORDEL_CONTRACTS_DIR") {
        Some(directory) => directory.into(),
        None => {
            let start = std::env::var_os("CARGO_MANIFEST_DIR")
                .ok_or("CARGO_MANIFEST_DIR is not set; set SYNORDEL_CONTRACTS_DIR")?;
            synordel_idl_compiler::find_contracts_dir(Path::new(&start), name).ok_or_else(|| {
                format!(
                    "no `contracts/{name}` in {} or above",
                    Path::new(&start).display()
                )
            })?
        }
    };
    let (mut code, files) = synordel_idl_compiler::compile_path(&directory, name)
        .map_err(|diagnostic| format!("{}/{diagnostic}", directory.display()))?;
    // Makes cargo compile again when one of the files changes.
    for file in files {
        let path = file.to_str().ok_or("path is not UTF-8")?;
        code.push_str(&format!(
            "const _: &[::core::primitive::u8] = ::core::include_bytes!({path:?});\n"
        ));
    }
    Ok(code)
}
