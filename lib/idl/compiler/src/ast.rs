//! Syntax tree. Every name keeps its position for messages of the checker.

use crate::Position;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub position: Position,
}

pub type Docs = Vec<String>;

#[derive(Debug)]
pub struct File {
    pub name: String,
    pub uses: Vec<Use>,
    pub types: Vec<TypeDecl>,
    pub contracts: Vec<Contract>,
}

#[derive(Debug)]
pub struct Use {
    pub file: String,
    pub position: Position,
}

#[derive(Debug)]
pub struct TypeDecl {
    pub docs: Docs,
    pub name: Name,
    pub kind: TypeKind,
}

#[derive(Debug)]
pub enum TypeKind {
    Struct(Vec<Field>),
    Enum(Vec<Variant>),
    Error(Vec<Variant>),
    Union(Vec<Variant>),
}

/// Struct field, method parameter or element of a named result.
#[derive(Debug)]
pub struct Field {
    pub docs: Docs,
    pub name: Name,
    pub ty: Type,
}

/// `payload` only in unions.
#[derive(Debug)]
pub struct Variant {
    pub docs: Docs,
    pub name: Name,
    pub payload: Option<Type>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Bool,
    U8,
    U16,
    U32,
    U64,
    I32,
    I64,
    F32,
    F64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Memory,
    Channel,
    Event,
    Domain,
    Thread,
    Port,
    Interrupt,
    IoPorts,
    Authority,
    Lease,
    Any,
}

#[derive(Debug)]
pub enum Type {
    Scalar(Scalar),
    String,
    Bytes,
    Capability(Capability),
    Client(Name),
    Server(Name),
    List(Box<Type>),
    Option(Box<Type>),
    Array(Scalar, usize),
    Named(Name),
}

#[derive(Debug)]
pub struct Contract {
    pub docs: Docs,
    /// Full name such as `synordel.example.Counter`.
    pub full_name: String,
    /// Last segment.
    pub name: Name,
    pub version: u32,
    pub types: Vec<TypeDecl>,
    /// Methods and oneway messages; ordinal = index + 1.
    pub methods: Vec<Method>,
    /// Ordinal = 0x8000_0000 + index + 1.
    pub events: Vec<Event>,
}

#[derive(Debug)]
pub struct Method {
    pub docs: Docs,
    pub name: Name,
    pub parameters: Vec<Field>,
    pub kind: MethodKind,
}

#[derive(Debug)]
pub enum MethodKind {
    Oneway,
    Call {
        result: ResultType,
        error: Option<Name>,
    },
}

#[derive(Debug)]
pub enum ResultType {
    None,
    Single(Type),
    /// Becomes a struct named after the method.
    Named(Vec<Field>),
}

#[derive(Debug)]
pub struct Event {
    pub docs: Docs,
    pub name: Name,
    pub parameters: Vec<Field>,
}

impl Contract {
    /// FNV-1a over the name and the little-endian version.
    pub fn id(&self) -> u32 {
        let version = self.version.to_le_bytes();
        self.full_name
            .bytes()
            .chain(version)
            .fold(0x811c_9dc5, |hash: u32, byte| {
                (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
            })
    }
}
