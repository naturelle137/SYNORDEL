//! Writes Rust source for a checked file.
//!
//! All paths are absolute because a contract may declare types called
//! `Result` or `Vec`.

use std::fmt::Write;

use crate::ast::*;
use crate::check::{
    Files, Resolved, Scope, declaration_traits, is_recursive, pascal_case, result_name, snake_case,
    type_traits,
};
use crate::module_name;

const EVENT_BIT: u32 = 0x8000_0000;

pub fn generate(file: &File, files: &Files) -> String {
    let scope = Scope {
        files,
        file,
        contract: None,
    };
    let mut generator = Generator { out: String::new() };
    for declaration in &file.types {
        generator.declaration(Resolved { scope, declaration });
    }
    for contract in &file.contracts {
        generator.contract(scope.within(contract), contract);
    }
    generator.out
}

struct Generator {
    out: String,
}

/// Appends one line of formatted source.
macro_rules! line {
    ($generator:expr, $($argument:tt)*) => {{
        // Writing to a String cannot fail.
        let _ = writeln!($generator.out, $($argument)*);
    }};
}

/// Field and parameter names may be Rust keywords (`type`, `move`).
fn identifier(name: &str) -> String {
    const KEYWORDS: &[&str] = &[
        "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do",
        "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in",
        "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
        "return", "static", "struct", "trait", "true", "try", "type", "typeof", "unsafe",
        "unsized", "use", "virtual", "where", "while", "yield",
    ];
    if KEYWORDS.contains(&name) {
        format!("r#{name}")
    } else {
        name.to_string()
    }
}

/// Path of an item declared at file level, as seen from `scope`.
fn file_item(scope: Scope, declared_in: &File, name: &str) -> String {
    if declared_in.name != scope.file.name {
        let module = module_name(&declared_in.name).unwrap_or_default();
        format!("::synordel_contracts::{module}::{name}")
    } else if scope.contract.is_some() {
        format!("super::{name}")
    } else {
        name.to_string()
    }
}

fn named_type(scope: Scope, name: &Name) -> String {
    match scope.resolve(&name.text) {
        Some(resolved) if resolved.scope.contract.is_none() => {
            file_item(scope, resolved.scope.file, &name.text)
        }
        _ => name.text.clone(),
    }
}

fn contract_marker(scope: Scope, name: &Name) -> String {
    match scope.resolve_contract(&name.text) {
        Some(file) => file_item(scope, file, &name.text),
        None => name.text.clone(),
    }
}

fn scalar(scalar: Scalar) -> &'static str {
    match scalar {
        Scalar::Bool => "::core::primitive::bool",
        Scalar::U8 => "::core::primitive::u8",
        Scalar::U16 => "::core::primitive::u16",
        Scalar::U32 => "::core::primitive::u32",
        Scalar::U64 => "::core::primitive::u64",
        Scalar::I32 => "::core::primitive::i32",
        Scalar::I64 => "::core::primitive::i64",
        Scalar::F32 => "::core::primitive::f32",
        Scalar::F64 => "::core::primitive::f64",
    }
}

fn capability(capability: Capability) -> &'static str {
    match capability {
        Capability::Memory => "::synordel_idl::sys::Memory",
        Capability::Channel => "::synordel_idl::sys::Channel",
        Capability::Event => "::synordel_idl::sys::Event",
        Capability::Domain => "::synordel_idl::sys::Domain",
        Capability::Thread => "::synordel_idl::sys::Thread",
        Capability::Port => "::synordel_idl::sys::Port",
        Capability::Interrupt => "::synordel_idl::sys::Interrupt",
        Capability::IoPorts => "::synordel_idl::sys::IoPorts",
        Capability::Authority => "::synordel_idl::sys::Authority",
        Capability::Lease => "::synordel_idl::sys::Lease",
        Capability::Any => "::synordel_idl::sys::Handle",
    }
}

fn owned(scope: Scope, ty: &Type) -> String {
    match ty {
        Type::Scalar(kind) => scalar(*kind).to_string(),
        Type::String => "::synordel_idl::private::String".into(),
        Type::Bytes => "::synordel_idl::private::Vec<::core::primitive::u8>".into(),
        Type::Capability(kind) => capability(*kind).to_string(),
        Type::Client(name) => format!(
            "::synordel_idl::ClientEnd<{}>",
            contract_marker(scope, name)
        ),
        Type::Server(name) => format!(
            "::synordel_idl::ServerEnd<{}>",
            contract_marker(scope, name)
        ),
        Type::List(element) => {
            format!("::synordel_idl::private::Vec<{}>", owned(scope, element))
        }
        Type::Option(element) => format!("::core::option::Option<{}>", owned(scope, element)),
        Type::Array(element, length) => format!("[{}; {length}]", scalar(*element)),
        Type::Named(name) => named_type(scope, name),
    }
}

/// Type of a client method's argument: borrowed unless the value is small or
/// carries capabilities, which move.
fn argument(scope: Scope, ty: &Type) -> String {
    let traits = type_traits(scope, ty);
    match ty {
        Type::String => "&::core::primitive::str".into(),
        Type::Bytes => "&[::core::primitive::u8]".into(),
        Type::List(element) if traits.plain => format!("&[{}]", owned(scope, element)),
        Type::Option(element) => format!("::core::option::Option<{}>", argument(scope, element)),
        Type::Named(_) if traits.plain && !traits.copy => format!("&{}", owned(scope, ty)),
        _ => owned(scope, ty),
    }
}

fn parameters(scope: Scope, fields: &[Field], ty: fn(Scope, &Type) -> String) -> String {
    fields
        .iter()
        .map(|field| {
            format!(
                ", {}: {}",
                identifier(&field.name.text),
                ty(scope, &field.ty)
            )
        })
        .collect()
}

fn encode_arguments(fields: &[Field]) -> String {
    let mut body = String::from("|__e| {");
    for field in fields {
        let name = identifier(&field.name.text);
        let _ = write!(body, " ::synordel_idl::Encode::encode({name}, __e)?;");
    }
    body.push_str(" ::core::result::Result::Ok(()) }");
    body
}

impl Generator {
    fn docs(&mut self, docs: &[String]) {
        for doc in docs {
            line!(self, "#[doc = {doc:?}]");
        }
    }

    fn derives(&mut self, resolved: Resolved) {
        let traits = declaration_traits(resolved);
        let mut derives = vec!["::core::fmt::Debug"];
        if traits.plain {
            derives.extend(["::core::clone::Clone", "::core::cmp::PartialEq"]);
        }
        if traits.copy {
            derives.push("::core::marker::Copy");
        }
        if traits.plain && traits.total {
            derives.extend([
                "::core::cmp::Eq",
                "::core::cmp::PartialOrd",
                "::core::cmp::Ord",
                "::core::hash::Hash",
            ]);
        }
        if traits.default {
            derives.push("::core::default::Default");
        }
        line!(self, "#[derive({})]", derives.join(", "));
    }

    fn declaration(&mut self, resolved: Resolved) {
        let name = &resolved.declaration.name.text;
        self.docs(&resolved.declaration.docs);
        self.derives(resolved);
        match &resolved.declaration.kind {
            TypeKind::Struct(fields) => {
                self.struct_body(resolved.scope, name, fields);
                let plain = declaration_traits(resolved).plain;
                self.struct_wire(resolved.scope, name, fields, plain, is_recursive(resolved));
            }
            TypeKind::Enum(variants) => self.enumeration(name, variants, true),
            TypeKind::Error(variants) => {
                self.enumeration(name, variants, false);
                self.error_traits(name, variants);
            }
            TypeKind::Union(variants) => self.union(resolved, name, variants),
        }
    }

    fn struct_body(&mut self, scope: Scope, name: &str, fields: &[Field]) {
        line!(self, "pub struct {name} {{");
        for field in fields {
            self.docs(&field.docs);
            line!(
                self,
                "pub {}: {},",
                identifier(&field.name.text),
                owned(scope, &field.ty)
            );
        }
        line!(self, "}}");
    }

    fn struct_wire(
        &mut self,
        scope: Scope,
        name: &str,
        fields: &[Field],
        plain: bool,
        recursive: bool,
    ) {
        let reference = if plain { "&" } else { "" };
        let mut encode = String::new();
        let mut decode = String::new();
        let mut size = String::from("0");
        for field in fields {
            let field_name = identifier(&field.name.text);
            let _ = write!(
                encode,
                "::synordel_idl::Encode::encode({reference}self.{field_name}, __e)?; "
            );
            let _ = write!(
                decode,
                "{field_name}: ::synordel_idl::Decode::decode(__d)?, "
            );
            let _ = write!(
                size,
                " + <{} as ::synordel_idl::Decode>::MIN_SIZE",
                owned(scope, &field.ty)
            );
        }
        self.encode_impl(
            name,
            &format!("{encode}::core::result::Result::Ok(())"),
            plain,
            recursive,
        );
        self.decode_impl(
            name,
            &size,
            &format!("::core::result::Result::Ok(Self {{ {decode}}})"),
            recursive,
        );
    }

    /// Plain types are encoded by reference; the owned form delegates.
    fn encode_impl(&mut self, name: &str, body: &str, plain: bool, recursive: bool) {
        let body = if recursive {
            format!("__e.nested(|__e| {{ {body} }})")
        } else {
            body.to_string()
        };
        let signature = "#[inline] fn encode(self, __e: &mut ::synordel_idl::Encoder) \
             -> ::core::result::Result<(), ::synordel_idl::EncodeError>";
        if plain {
            line!(
                self,
                "impl ::synordel_idl::Encode for &{name} {{ {signature} {{ {body} }} }}"
            );
            line!(
                self,
                "impl ::synordel_idl::Encode for {name} {{ {signature} \
                 {{ ::synordel_idl::Encode::encode(&self, __e) }} }}"
            );
        } else {
            line!(
                self,
                "impl ::synordel_idl::Encode for {name} {{ {signature} {{ {body} }} }}"
            );
        }
    }

    fn decode_impl(&mut self, name: &str, size: &str, body: &str, recursive: bool) {
        let body = if recursive {
            format!("__d.nested(|__d| {{ {body} }})")
        } else {
            body.to_string()
        };
        line!(
            self,
            "impl ::synordel_idl::Decode for {name} {{ \
             const MIN_SIZE: ::core::primitive::usize = {size}; \
             fn decode(__d: &mut ::synordel_idl::Decoder<'_>) \
             -> ::core::result::Result<Self, ::synordel_idl::DecodeError> {{ {body} }} }}"
        );
    }

    fn enumeration(&mut self, name: &str, variants: &[Variant], default: bool) {
        line!(self, "#[repr(u32)]");
        line!(self, "pub enum {name} {{");
        for (value, variant) in variants.iter().enumerate() {
            self.docs(&variant.docs);
            if value == 0 && default {
                line!(self, "#[default]");
            }
            line!(self, "{} = {value},", variant.name.text);
        }
        line!(self, "}}");
        let all: String = variants
            .iter()
            .map(|variant| format!("Self::{}, ", variant.name.text))
            .collect();
        line!(self, "impl {name} {{");
        line!(self, "/// All variants in declaration order.");
        line!(self, "pub const ALL: &'static [Self] = &[{all}];");
        line!(self, "}}");
        self.encode_impl(
            name,
            "::synordel_idl::Encode::encode(*self as ::core::primitive::u32, __e)",
            true,
            false,
        );
        self.decode_impl(
            name,
            "4",
            "let __value = __d.u32()?; Self::ALL.get(__value as ::core::primitive::usize)\
             .copied().ok_or(::synordel_idl::DecodeError::BadVariant)",
            false,
        );
    }

    fn error_traits(&mut self, name: &str, variants: &[Variant]) {
        line!(
            self,
            "impl ::core::fmt::Display for {name} {{ \
             fn fmt(&self, __f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{"
        );
        line!(self, "__f.write_str(match self {{");
        for variant in variants {
            let variant = &variant.name.text;
            line!(
                self,
                "Self::{variant} => {:?},",
                format!("{name}: {variant}")
            );
        }
        line!(self, "}}) }} }}");
        line!(self, "impl ::core::error::Error for {name} {{}}");
    }

    fn union(&mut self, resolved: Resolved, name: &str, variants: &[Variant]) {
        let traits = declaration_traits(resolved);
        line!(self, "pub enum {name} {{");
        for (index, variant) in variants.iter().enumerate() {
            self.docs(&variant.docs);
            if index == 0 && traits.default {
                line!(self, "#[default]");
            }
            match &variant.payload {
                Some(ty) => line!(
                    self,
                    "{}({}),",
                    variant.name.text,
                    owned(resolved.scope, ty)
                ),
                None => line!(self, "{},", variant.name.text),
            }
        }
        line!(self, "}}");
        let mut encode = String::from("match self { ");
        let mut decode = String::from("::core::result::Result::Ok(match __d.u32()? { ");
        for (tag, variant) in variants.iter().enumerate() {
            let variant_name = &variant.name.text;
            if variant.payload.is_some() {
                let _ = write!(
                    encode,
                    "{name}::{variant_name}(__value) => {{ __e.u32({tag})?; \
                     ::synordel_idl::Encode::encode(__value, __e) }} "
                );
                let _ = write!(
                    decode,
                    "{tag} => Self::{variant_name}(::synordel_idl::Decode::decode(__d)?), "
                );
            } else {
                let _ = write!(encode, "{name}::{variant_name} => __e.u32({tag}), ");
                let _ = write!(decode, "{tag} => Self::{variant_name}, ");
            }
        }
        encode.push('}');
        decode.push_str(
            "_ => return ::core::result::Result::Err(::synordel_idl::DecodeError::BadVariant) })",
        );
        let recursive = is_recursive(resolved);
        self.encode_impl(name, &encode, traits.plain, recursive);
        self.decode_impl(name, "4", &decode, recursive);
    }

    fn contract(&mut self, scope: Scope, contract: &Contract) {
        let name = &contract.name.text;
        let module = identifier(&snake_case(name));
        self.docs(&contract.docs);
        line!(
            self,
            "#[doc = \"\"] #[doc = \"Marker of the contract; client, server and types are in [`{module}`].\"]"
        );
        line!(
            self,
            "#[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::marker::Copy)] pub enum {name} {{}}"
        );
        line!(
            self,
            "impl ::synordel_idl::Contract for {name} {{ \
             const NAME: &'static ::core::primitive::str = {:?}; \
             const VERSION: ::core::primitive::u32 = {}; \
             const ID: ::core::primitive::u32 = {:#010x}; \
             type Client = {module}::Client; type EventSender = {module}::EventSender; }}",
            contract.full_name,
            contract.version,
            contract.id()
        );
        self.docs(&contract.docs);
        line!(
            self,
            "#[allow(async_fn_in_trait, unused_variables, clippy::all)] pub mod {module} {{"
        );
        for declaration in &contract.types {
            self.declaration(Resolved { scope, declaration });
        }
        for method in &contract.methods {
            if let MethodKind::Call {
                result: ResultType::Named(fields),
                ..
            } = &method.kind
            {
                self.result_struct(scope, &method.name, fields);
            }
        }
        line!(
            self,
            "/// Client end of the contract as it travels in messages.\n\
             pub type ClientEnd = ::synordel_idl::ClientEnd<super::{name}>;\n\
             /// Server end of the contract as it travels in messages.\n\
             pub type ServerEnd = ::synordel_idl::ServerEnd<super::{name}>;\n\
             /// Connection a request arrived on; `events` reaches its client.\n\
             pub type Context = ::synordel_idl::Context<super::{name}>;\n\
             /// Creates both ends of a new connection.\n\
             pub fn pair() -> ::core::result::Result<(Client, ServerEnd), ::synordel_idl::sys::Error> {{ \
             ::synordel_idl::pair::<super::{name}>().map(|(client, server)| (client.into_client(), server)) }}"
        );
        self.client(scope, contract);
        self.events(scope, contract);
        self.server(scope, contract);
        line!(self, "}}");
    }

    fn result_struct(&mut self, scope: Scope, method: &Name, fields: &[Field]) {
        let name = result_name(method);
        let plain = fields.iter().all(|f| type_traits(scope, &f.ty).plain);
        line!(self, "/// Result of `{}`.", method.text);
        if plain {
            line!(
                self,
                "#[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::cmp::PartialEq)]"
            );
        } else {
            line!(self, "#[derive(::core::fmt::Debug)]");
        }
        self.struct_body(scope, &name, fields);
        self.struct_wire(scope, &name, fields, plain, false);
    }

    fn client(&mut self, scope: Scope, contract: &Contract) {
        let marker = &contract.name.text;
        line!(
            self,
            "/// Client side of [`{marker}`](super::{marker}). Clones share the connection.\n\
             #[derive(::core::clone::Clone, ::core::fmt::Debug)]\n\
             pub struct Client {{ core: ::synordel_idl::ClientCore }}\n\
             impl ::core::convert::From<::synordel_idl::sys::Channel> for Client {{ \
             fn from(channel: ::synordel_idl::sys::Channel) -> Self {{ \
             Self {{ core: ::synordel_idl::ClientCore::new(channel, <super::{marker} as ::synordel_idl::Contract>::ID) }} }} }}\n\
             impl ::core::convert::AsRef<::synordel_idl::ClientCore> for Client {{ \
             fn as_ref(&self) -> &::synordel_idl::ClientCore {{ &self.core }} }}\n\
             impl Client {{\n\
             /// Speaks the contract over `channel`.\n\
             pub fn from_channel(channel: ::synordel_idl::sys::Channel) -> Self {{ channel.into() }}\n\
             /// Takes the channel back; fails while clones or calls exist.\n\
             pub fn try_into_channel(self) -> ::core::result::Result<::synordel_idl::sys::Channel, Self> {{ \
             self.core.try_into_channel().map_err(|core| Self {{ core }}) }}\n\
             /// True once the server is known to be gone.\n\
             pub fn is_disconnected(&self) -> ::core::primitive::bool {{ self.core.is_disconnected() }}\n\
             /// Completes when the server is gone.\n\
             pub async fn disconnected(&self) {{ self.core.disconnected().await }}"
        );
        if !contract.events.is_empty() {
            line!(
                self,
                "/// Events sent by the server, starting with those not yet taken.\n\
                 pub fn events(&self) -> Events {{ ::synordel_idl::Events::new(self.core.clone()) }}\n\
                 /// Events dropped because nobody took them in time.\n\
                 pub fn lost_events(&self) -> ::core::primitive::u64 {{ self.core.lost_events() }}"
            );
        }
        for (index, method) in contract.methods.iter().enumerate() {
            let ordinal = index + 1;
            let name = identifier(&method.name.text);
            let arguments = parameters(scope, &method.parameters, argument);
            let encode = encode_arguments(&method.parameters);
            self.docs(&method.docs);
            match &method.kind {
                MethodKind::Oneway => {
                    line!(
                        self,
                        "pub fn {name}(&self{arguments}) -> ::core::result::Result<(), ::synordel_idl::SendError> \
                         {{ self.core.send({ordinal}, {encode}) }}"
                    );
                }
                MethodKind::Call { result, error } => {
                    let result = self.result(scope, &method.name, result);
                    let error = match error {
                        Some(error) => named_type(scope, error),
                        None => "::synordel_idl::NoError".into(),
                    };
                    let signature = format!(
                        "::core::result::Result<{result}, ::synordel_idl::CallError<{error}>>"
                    );
                    line!(
                        self,
                        "pub async fn {name}(&self{arguments}) -> {signature} \
                         {{ self.core.call({ordinal}, {encode}).await }}"
                    );
                    line!(
                        self,
                        "/// Blocking twin of [`Self::{}`]; stops the whole thread until the reply.",
                        method.name.text
                    );
                    line!(
                        self,
                        "pub fn {}_sync(&self{arguments}) -> {signature} \
                         {{ self.core.call_sync({ordinal}, {encode}) }}",
                        method.name.text
                    );
                }
            }
        }
        line!(self, "}}");
    }

    fn result(&self, scope: Scope, method: &Name, result: &ResultType) -> String {
        match result {
            ResultType::None => "()".into(),
            ResultType::Single(ty) => owned(scope, ty),
            ResultType::Named(_) => result_name(method),
        }
    }

    fn events(&mut self, scope: Scope, contract: &Contract) {
        let marker = &contract.name.text;
        line!(
            self,
            "/// Sends events to the client of one connection.\n\
             #[derive(::core::clone::Clone, ::core::fmt::Debug)]\n\
             pub struct EventSender {{ core: ::synordel_idl::EventCore }}\n\
             impl ::core::convert::From<&::synordel_idl::Connection<super::{marker}>> for EventSender {{ \
             fn from(connection: &::synordel_idl::Connection<super::{marker}>) -> Self {{ \
             Self {{ core: connection.event_core() }} }} }}\n\
             impl EventSender {{"
        );
        for (index, event) in contract.events.iter().enumerate() {
            self.docs(&event.docs);
            line!(
                self,
                "pub fn {}(&self{}) -> ::core::result::Result<(), ::synordel_idl::SendError> \
                 {{ self.core.send({:#x}, {}) }}",
                identifier(&event.name.text),
                parameters(scope, &event.parameters, argument),
                EVENT_BIT + index as u32 + 1,
                encode_arguments(&event.parameters)
            );
        }
        line!(self, "}}");
        if contract.events.is_empty() {
            return;
        }

        line!(
            self,
            "/// Stream of events, see [`Client::events`].\n\
             pub type Events = ::synordel_idl::Events<Event>;\n\
             #[derive(::core::fmt::Debug)]\n\
             pub enum Event {{"
        );
        let mut decode = String::new();
        for (index, event) in contract.events.iter().enumerate() {
            let variant = pascal_case(&event.name.text);
            self.docs(&event.docs);
            let mut fields = String::new();
            let mut values = String::new();
            for field in &event.parameters {
                let field_name = identifier(&field.name.text);
                let _ = write!(fields, "{field_name}: {}, ", owned(scope, &field.ty));
                let _ = write!(
                    values,
                    "{field_name}: ::synordel_idl::Decode::decode(__d)?, "
                );
            }
            if event.parameters.is_empty() {
                line!(self, "{variant},");
            } else {
                line!(self, "{variant} {{ {fields}}},");
                values = format!(" {{ {values}}}");
            }
            let _ = write!(
                decode,
                "{:#x} => Self::{variant}{values}, ",
                EVENT_BIT + index as u32 + 1
            );
        }
        line!(self, "}}");
        line!(
            self,
            "impl ::synordel_idl::DecodeEvent for Event {{ \
             fn decode_event(__ordinal: ::core::primitive::u32, __d: &mut ::synordel_idl::Decoder<'_>) \
             -> ::core::result::Result<::core::option::Option<Self>, ::synordel_idl::DecodeError> {{ \
             ::core::result::Result::Ok(::core::option::Option::Some(match __ordinal {{ {decode}\
             _ => return ::core::result::Result::Ok(::core::option::Option::None) }})) }} }}"
        );
    }

    fn server(&mut self, scope: Scope, contract: &Contract) {
        let marker = &contract.name.text;
        let mut signatures = Vec::new();
        for method in &contract.methods {
            let result = match &method.kind {
                MethodKind::Oneway => String::new(),
                MethodKind::Call { result, error } => {
                    let result = self.result(scope, &method.name, result);
                    match error {
                        Some(error) => format!(
                            " -> ::core::result::Result<{result}, {}>",
                            named_type(scope, error)
                        ),
                        None => format!(" -> {result}"),
                    }
                }
            };
            signatures.push(format!(
                "async fn {}(&self, cx: &Context{}){result}",
                identifier(&method.name.text),
                parameters(scope, &method.parameters, owned)
            ));
        }

        line!(
            self,
            "/// Server side of [`{marker}`](super::{marker}). Requests of one connection run\n\
             /// concurrently and start in the order they were sent.\n\
             pub trait Server {{"
        );
        for (method, signature) in contract.methods.iter().zip(&signatures) {
            self.docs(&method.docs);
            line!(self, "{signature};");
        }
        line!(self, "}}");

        line!(
            self,
            "impl<__S: Server> Server for ::synordel_idl::private::Rc<__S> {{"
        );
        for (method, signature) in contract.methods.iter().zip(&signatures) {
            let arguments: String = method
                .parameters
                .iter()
                .map(|field| format!(", {}", identifier(&field.name.text)))
                .collect();
            line!(
                self,
                "{signature} {{ Server::{}(&**self, cx{arguments}).await }}",
                identifier(&method.name.text)
            );
        }
        line!(self, "}}");

        line!(
            self,
            "/// Answers requests until the client is gone and the last handler is done.\n\
             /// A malformed request closes the connection and is reported as an error.\n\
             pub async fn serve<__S: Server>(connection: impl ::core::convert::Into<::synordel_idl::Connection<super::{marker}>>, server: __S) \
             -> ::core::result::Result<(), ::synordel_idl::ServeError> {{ \
             let connection = connection.into(); \
             let cx = connection.context(); \
             let (server, cx) = (&server, &cx); \
             ::synordel_idl::serve(&connection, move |request| dispatch(server, cx, request)).await }}"
        );
        line!(
            self,
            "async fn dispatch<__S: Server>(__server: &__S, __cx: &Context, mut __request: ::synordel_idl::Request) \
             -> ::core::result::Result<::synordel_idl::Answer, ::synordel_idl::DecodeError> {{ \
             match __request.ordinal() {{"
        );
        for (index, method) in contract.methods.iter().enumerate() {
            let decoder = match method.kind {
                MethodKind::Oneway => "oneway",
                MethodKind::Call { .. } => "call",
            };
            line!(
                self,
                "{} => {{ let mut __d = __request.{decoder}()?;",
                index + 1
            );
            let mut arguments = String::new();
            // Numbered so that no parameter name can collide.
            for (position, field) in method.parameters.iter().enumerate() {
                line!(
                    self,
                    "let __{position}: {} = ::synordel_idl::Decode::decode(&mut __d)?;",
                    owned(scope, &field.ty)
                );
                let _ = write!(arguments, ", __{position}");
            }
            let call = format!(
                "Server::{}(__server, __cx{arguments}).await",
                identifier(&method.name.text)
            );
            line!(self, "__d.finish()?;");
            let answer = match &method.kind {
                MethodKind::Oneway => format!("{call}; __request.no_answer()"),
                MethodKind::Call { error: None, .. } => format!("__request.answer({call})"),
                MethodKind::Call { error: Some(_), .. } => {
                    format!("__request.answer_result({call})")
                }
            };
            line!(self, "::core::result::Result::Ok({{ {answer} }}) }}");
        }
        line!(
            self,
            "_ => ::core::result::Result::Ok(__request.unknown_method()), }} }}"
        );
    }
}
