//! Name resolution and semantic checks, and the type properties the generator
//! needs.

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::*;
use crate::{Diagnostic, Position};

pub type Files = BTreeMap<String, File>;

/// A place where names are looked up: a file, or a contract inside it.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub files: &'a Files,
    pub file: &'a File,
    pub contract: Option<&'a Contract>,
}

/// A declared type together with the scope it was declared in.
#[derive(Clone, Copy)]
pub struct Resolved<'a> {
    pub scope: Scope<'a>,
    pub declaration: &'a TypeDecl,
}

impl Resolved<'_> {
    fn key(&self) -> (String, String, String) {
        (
            self.scope.file.name.clone(),
            self.scope
                .contract
                .map_or(String::new(), |contract| contract.name.text.clone()),
            self.declaration.name.text.clone(),
        )
    }
}

impl<'a> Scope<'a> {
    pub fn within(self, contract: &'a Contract) -> Scope<'a> {
        Scope {
            contract: Some(contract),
            ..self
        }
    }

    fn imports(self) -> impl Iterator<Item = Scope<'a>> {
        self.file.uses.iter().map(move |import| Scope {
            files: self.files,
            file: &self.files[&import.file],
            contract: None,
        })
    }

    pub fn resolve(self, name: &str) -> Option<Resolved<'a>> {
        let find = |scope: Scope<'a>, types: &'a [TypeDecl]| {
            types
                .iter()
                .find(|declaration| declaration.name.text == name)
                .map(|declaration| Resolved { scope, declaration })
        };
        self.contract
            .and_then(|contract| find(self, &contract.types))
            .or_else(|| {
                let file = Scope {
                    contract: None,
                    ..self
                };
                find(file, &self.file.types)
            })
            .or_else(|| {
                self.imports()
                    .find_map(|import| find(import, &import.file.types))
            })
    }

    pub fn resolve_contract(self, name: &str) -> Option<&'a File> {
        std::iter::once(self)
            .chain(self.imports())
            .map(|scope| scope.file)
            .find(|file| file.contracts.iter().any(|c| c.name.text == name))
    }
}

pub fn pascal_case(name: &str) -> String {
    name.split('_')
        .map(|word| word[..1].to_ascii_uppercase() + &word[1..])
        .collect()
}

pub fn snake_case(name: &str) -> String {
    let characters: Vec<char> = name.chars().collect();
    let mut result = String::new();
    for (index, character) in characters.iter().enumerate() {
        let starts_word = character.is_ascii_uppercase()
            && index > 0
            && (!characters[index - 1].is_ascii_uppercase()
                || characters
                    .get(index + 1)
                    .is_some_and(char::is_ascii_lowercase));
        if starts_word {
            result.push('_');
        }
        result.push(character.to_ascii_lowercase());
    }
    result
}

/// Struct for the named results of a method.
pub fn result_name(method: &Name) -> String {
    pascal_case(&method.text) + "Result"
}

/// Names the generator defines in every contract module.
const RESERVED_TYPES: &[&str] = &[
    "Client",
    "ClientEnd",
    "Context",
    "Event",
    "EventSender",
    "Events",
    "Server",
    "ServerEnd",
];
/// Inherent functions of every generated client.
const RESERVED_METHODS: &[&str] = &[
    "disconnected",
    "events",
    "from_channel",
    "is_disconnected",
    "lost_events",
    "try_into_channel",
];

pub fn check(file: &File, files: &Files) -> Result<(), Diagnostic> {
    let checker = Checker { file, files };
    checker.file()
}

struct Checker<'a> {
    file: &'a File,
    files: &'a Files,
}

type Checked = Result<(), Diagnostic>;

impl<'a> Checker<'a> {
    fn error(&self, position: Position, message: impl Into<String>) -> Checked {
        Err(Diagnostic::new(&self.file.name, position, message))
    }

    fn file(&self) -> Checked {
        let scope = Scope {
            files: self.files,
            file: self.file,
            contract: None,
        };
        let mut names = BTreeMap::new();
        for import in scope.imports() {
            let types = import.file.types.iter().map(|t| &t.name);
            let contracts = import.file.contracts.iter().map(|c| &c.name);
            for name in types.chain(contracts) {
                let origin = format!("\"{}\"", import.file.name);
                if let Some(other) = names.insert(name.text.clone(), origin) {
                    let position = self
                        .file
                        .uses
                        .iter()
                        .find(|u| u.file == import.file.name)
                        .map_or(Position::START, |u| u.position);
                    return self.error(
                        position,
                        format!("`{}` is already imported from {other}", name.text),
                    );
                }
            }
        }
        let mut modules = BTreeSet::new();
        for contract in &self.file.contracts {
            self.type_name(&contract.name)?;
            self.unique(&mut names, &contract.name)?;
            if !modules.insert(snake_case(&contract.name.text)) {
                return self.error(
                    contract.name.position,
                    format!("module name of contract `{}` is taken", contract.name.text),
                );
            }
        }
        for declaration in &self.file.types {
            self.unique(&mut names, &declaration.name)?;
        }
        for declaration in &self.file.types {
            self.declaration(scope, declaration)?;
        }
        for contract in &self.file.contracts {
            self.contract(scope.within(contract), contract, names.clone())?;
        }
        Ok(())
    }

    fn unique(&self, names: &mut BTreeMap<String, String>, name: &Name) -> Checked {
        let here = format!("line {}", name.position.line);
        match names.insert(name.text.clone(), here) {
            Some(other) => self.error(
                name.position,
                format!("`{}` is already declared ({other})", name.text),
            ),
            None => Ok(()),
        }
    }

    fn type_name(&self, name: &Name) -> Checked {
        let valid = name.text.starts_with(|c: char| c.is_ascii_uppercase())
            && name.text.chars().all(|c| c.is_ascii_alphanumeric())
            && name.text != "Self";
        if valid {
            Ok(())
        } else {
            self.error(
                name.position,
                format!("`{}` must be written in PascalCase", name.text),
            )
        }
    }

    fn value_name(&self, name: &Name) -> Checked {
        let words_valid = name.text.split('_').all(|word| !word.is_empty());
        let valid = words_valid
            && name.text.starts_with(|c: char| c.is_ascii_lowercase())
            && !name.text.contains(|c: char| c.is_ascii_uppercase());
        if !valid {
            return self.error(
                name.position,
                format!("`{}` must be written in snake_case", name.text),
            );
        }
        if ["self", "super", "crate", "cx"].contains(&name.text.as_str()) {
            return self.error(name.position, format!("`{}` is reserved", name.text));
        }
        Ok(())
    }

    fn contract(
        &self,
        scope: Scope<'a>,
        contract: &'a Contract,
        mut names: BTreeMap<String, String>,
    ) -> Checked {
        for declaration in &contract.types {
            let name = &declaration.name;
            if RESERVED_TYPES.contains(&name.text.as_str()) {
                return self.error(
                    name.position,
                    format!("`{}` is generated for every contract", name.text),
                );
            }
            // Shadowing would let one name mean two things in one file.
            self.unique(&mut names, name)?;
        }
        for declaration in &contract.types {
            self.declaration(scope, declaration)?;
        }

        let mut methods = BTreeMap::new();
        for method in &contract.methods {
            self.value_name(&method.name)?;
            if RESERVED_METHODS.contains(&method.name.text.as_str()) {
                return self.error(
                    method.name.position,
                    format!("`{}` is generated for every client", method.name.text),
                );
            }
            self.unique(&mut methods, &method.name)?;
            self.fields(scope, &method.parameters)?;
            let MethodKind::Call { result, error } = &method.kind else {
                continue;
            };
            let twin = Name {
                text: format!("{}_sync", method.name.text),
                position: method.name.position,
            };
            self.unique(&mut methods, &twin)?;
            match result {
                ResultType::None => {}
                ResultType::Single(ty) => self.ty(scope, ty, method.name.position)?,
                ResultType::Named(fields) => {
                    self.fields(scope, fields)?;
                    let generated = Name {
                        text: result_name(&method.name),
                        position: method.name.position,
                    };
                    self.unique(&mut names, &generated)?;
                }
            }
            if let Some(error) = error {
                match scope.resolve(&error.text) {
                    None => {
                        return self
                            .error(error.position, format!("unknown error `{}`", error.text));
                    }
                    Some(found) if !matches!(found.declaration.kind, TypeKind::Error(_)) => {
                        return self.error(
                            error.position,
                            format!("`{}` is not declared with `error`", error.text),
                        );
                    }
                    Some(_) => {}
                }
            }
        }

        let mut events = BTreeMap::new();
        for event in &contract.events {
            self.value_name(&event.name)?;
            let variant = Name {
                text: pascal_case(&event.name.text),
                position: event.name.position,
            };
            self.unique(&mut events, &variant)?;
            self.fields(scope, &event.parameters)?;
        }
        Ok(())
    }

    fn fields(&self, scope: Scope<'a>, fields: &'a [Field]) -> Checked {
        let mut names = BTreeMap::new();
        for field in fields {
            self.value_name(&field.name)?;
            self.unique(&mut names, &field.name)?;
            self.ty(scope, &field.ty, field.name.position)?;
        }
        Ok(())
    }

    fn declaration(&self, scope: Scope<'a>, declaration: &'a TypeDecl) -> Checked {
        let name = &declaration.name;
        self.type_name(name)?;
        let empty = match &declaration.kind {
            TypeKind::Struct(fields) => {
                self.fields(scope, fields)?;
                fields.is_empty()
            }
            TypeKind::Enum(variants) | TypeKind::Error(variants) | TypeKind::Union(variants) => {
                let mut names = BTreeMap::new();
                for variant in variants {
                    self.type_name(&variant.name)?;
                    self.unique(&mut names, &variant.name)?;
                    if let Some(payload) = &variant.payload {
                        self.ty(scope, payload, variant.name.position)?;
                    }
                }
                variants.is_empty()
            }
        };
        if empty {
            // A type without content has no size on the wire, so the length
            // of a list of it could not be checked.
            return self.error(name.position, format!("`{}` is empty", name.text));
        }
        let start = Resolved { scope, declaration };
        if reaches(start, start, Follow::Inline) {
            return self.error(
                name.position,
                format!(
                    "`{}` contains itself and has no finite size; use a `list`",
                    name.text
                ),
            );
        }
        Ok(())
    }

    fn ty(&self, scope: Scope<'a>, ty: &'a Type, position: Position) -> Checked {
        match ty {
            Type::List(element) | Type::Option(element) => self.ty(scope, element, position),
            Type::Client(name) | Type::Server(name) => {
                if scope.resolve_contract(&name.text).is_some() {
                    Ok(())
                } else {
                    self.error(name.position, format!("unknown contract `{}`", name.text))
                }
            }
            Type::Named(name) => {
                if scope.resolve(&name.text).is_some() {
                    Ok(())
                } else if scope.resolve_contract(&name.text).is_some() {
                    self.error(
                        name.position,
                        format!("`{0}` is a contract; write `client<{0}>`", name.text),
                    )
                } else {
                    self.error(name.position, format!("unknown type `{}`", name.text))
                }
            }
            _ => Ok(()),
        }
    }
}

/// Which references [`reaches`] follows.
#[derive(Clone, Copy, PartialEq)]
enum Follow {
    /// Only those stored in place, i.e. not through a list.
    Inline,
    All,
}

fn referenced<'a>(ty: &'a Type, follow: Follow) -> Option<&'a Name> {
    match ty {
        Type::Named(name) => Some(name),
        Type::Option(element) => referenced(element, follow),
        Type::List(element) if follow == Follow::All => referenced(element, follow),
        _ => None,
    }
}

fn member_types(declaration: &TypeDecl) -> Vec<&Type> {
    match &declaration.kind {
        TypeKind::Struct(fields) => fields.iter().map(|field| &field.ty).collect(),
        TypeKind::Union(variants) => variants.iter().filter_map(|v| v.payload.as_ref()).collect(),
        TypeKind::Enum(_) | TypeKind::Error(_) => Vec::new(),
    }
}

/// True if values of `start` can contain values of `target`.
fn reaches(start: Resolved, target: Resolved, follow: Follow) -> bool {
    let mut seen = BTreeSet::new();
    let mut open = vec![start];
    while let Some(current) = open.pop() {
        for ty in member_types(current.declaration) {
            let Some(next) =
                referenced(ty, follow).and_then(|name| current.scope.resolve(&name.text))
            else {
                continue;
            };
            if next.key() == target.key() {
                return true;
            }
            if seen.insert(next.key()) {
                open.push(next);
            }
        }
    }
    false
}

pub fn is_recursive(declaration: Resolved) -> bool {
    reaches(declaration, declaration, Follow::All)
}

/// Properties that decide which traits a generated type gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Traits {
    /// Carries no capability, so it can be cloned, compared and sent by
    /// reference.
    pub plain: bool,
    pub copy: bool,
    /// Without floats: total equality, order and hash.
    pub total: bool,
    pub default: bool,
}

impl Traits {
    const ALL: Traits = Traits {
        plain: true,
        copy: true,
        total: true,
        default: true,
    };

    fn and(self, other: Traits) -> Traits {
        Traits {
            plain: self.plain && other.plain,
            copy: self.copy && other.copy,
            total: self.total && other.total,
            default: self.default && other.default,
        }
    }
}

pub fn type_traits(scope: Scope, ty: &Type) -> Traits {
    traits_of(scope, ty, &mut BTreeSet::new())
}

pub fn declaration_traits(declaration: Resolved) -> Traits {
    traits_of_declaration(declaration, &mut BTreeSet::new())
}

type Seen = BTreeSet<(String, String, String)>;

fn traits_of(scope: Scope, ty: &Type, seen: &mut Seen) -> Traits {
    match ty {
        Type::Scalar(Scalar::F32 | Scalar::F64) => Traits {
            total: false,
            ..Traits::ALL
        },
        Type::Scalar(_) => Traits::ALL,
        Type::Array(element, length) => Traits {
            default: *length <= 32,
            ..traits_of(scope, &Type::Scalar(*element), seen)
        },
        Type::String | Type::Bytes => Traits {
            copy: false,
            ..Traits::ALL
        },
        Type::Capability(_) | Type::Client(_) | Type::Server(_) => Traits {
            plain: false,
            copy: false,
            total: false,
            default: false,
        },
        Type::List(element) => Traits {
            copy: false,
            default: true,
            ..traits_of(scope, element, seen)
        },
        Type::Option(element) => Traits {
            default: true,
            ..traits_of(scope, element, seen)
        },
        // Unknown names were reported by the checker.
        Type::Named(name) => scope.resolve(&name.text).map_or(Traits::ALL, |resolved| {
            traits_of_declaration(resolved, seen)
        }),
    }
}

fn traits_of_declaration(resolved: Resolved, seen: &mut Seen) -> Traits {
    // Inside a cycle the other members decide.
    if !seen.insert(resolved.key()) {
        return Traits::ALL;
    }
    let mut traits = member_types(resolved.declaration)
        .into_iter()
        .fold(Traits::ALL, |traits, ty| {
            traits.and(traits_of(resolved.scope, ty, seen))
        });
    match &resolved.declaration.kind {
        TypeKind::Struct(_) | TypeKind::Enum(_) => {}
        TypeKind::Error(_) => traits.default = false,
        TypeKind::Union(variants) => traits.default = variants[0].payload.is_none(),
    }
    seen.remove(&resolved.key());
    traits
}
