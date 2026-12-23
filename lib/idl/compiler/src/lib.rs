//! Compiler for contracts (`contracts/*.sidl`, language: `docs/contracts.md`).
//!
//! [`compile`] reads one file and everything it imports, checks it and returns
//! Rust source. It runs on the host only: inside the `contract!` macro and in
//! tests. The generated code refers to `::synordel_idl` (wire format, client
//! and server core) and to `::synordel_contracts` for imported files, so each
//! shared type exists exactly once in the system.

mod ast;
mod check;
mod diagnostic;
mod generate;
mod lexer;
mod parser;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use ast::File;
pub use diagnostic::{Diagnostic, Position};

/// Result of compiling one contract file.
#[derive(Debug)]
pub struct Output {
    /// Rust items: the shared types of the file, then one marker type and one
    /// module per contract.
    pub code: String,
    /// The file itself and all direct and indirect imports.
    pub files: Vec<String>,
}

/// Compiles `name`; `load` returns the text of a file by the name used in
/// `use "…";`.
pub fn compile(
    name: &str,
    load: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Output, Diagnostic> {
    let mut files = BTreeMap::new();
    let mut stack = Vec::new();
    load_file(name, None, load, &mut files, &mut stack)?;
    // Imports are checked too: an error in `common.sidl` is reported there and
    // not as a strange message about its users.
    for file in files.values() {
        check::check(file, &files)?;
    }
    let code = generate::generate(&files[name], &files);
    Ok(Output {
        code,
        files: files.into_keys().collect(),
    })
}

/// Compiles a file from a contracts directory. Returns the absolute paths of
/// all files read, for change tracking.
pub fn compile_path(directory: &Path, name: &str) -> Result<(String, Vec<PathBuf>), Diagnostic> {
    let output = compile(name, &mut |file| {
        std::fs::read_to_string(directory.join(file)).map_err(|error| error.to_string())
    })?;
    let files = output.files.iter().map(|f| directory.join(f)).collect();
    Ok((output.code, files))
}

/// Finds the directory holding contract `name`: `contracts/` in `start` or in
/// one of its parents.
pub fn find_contracts_dir(start: &Path, name: &str) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|directory| directory.join("contracts"))
        .find(|directory| directory.join(name).is_file())
}

fn load_file(
    name: &str,
    imported_at: Option<(&str, Position)>,
    load: &mut dyn FnMut(&str) -> Result<String, String>,
    files: &mut BTreeMap<String, File>,
    stack: &mut Vec<String>,
) -> Result<(), Diagnostic> {
    let (at_file, at) = imported_at.unwrap_or((name, Position::START));
    if stack.iter().any(|open| open == name) {
        return Err(Diagnostic::new(
            at_file,
            at,
            format!("circular import: {} -> {name}", stack.join(" -> ")),
        ));
    }
    if files.contains_key(name) {
        return Ok(());
    }
    if module_name(name).is_none() {
        return Err(Diagnostic::new(
            at_file,
            at,
            format!("file name \"{name}\" must have the form `lower_case.sidl`"),
        ));
    }
    let text = load(name).map_err(|error| {
        Diagnostic::new(at_file, at, format!("cannot read \"{name}\": {error}"))
    })?;
    let file = parser::parse(name, &text)?;
    stack.push(name.to_string());
    for import in &file.uses {
        load_file(
            &import.file,
            Some((name, import.position)),
            load,
            files,
            stack,
        )?;
    }
    stack.pop();
    files.insert(name.to_string(), file);
    Ok(())
}

/// Rust module of a file inside `synordel-contracts`.
fn module_name(file: &str) -> Option<&str> {
    let stem = file.strip_suffix(".sidl")?;
    let valid = stem.starts_with(|c: char| c.is_ascii_lowercase())
        && stem
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    valid.then_some(stem)
}

#[cfg(test)]
mod tests;
