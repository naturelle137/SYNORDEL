use crate::ast::*;
use crate::lexer::{Token, lex};
use crate::{Diagnostic, Position};

/// Nesting of `list<option<…>>` in one type; keeps the parser's recursion
/// bounded.
const MAX_TYPE_DEPTH: u32 = 8;

pub fn parse(file: &str, text: &str) -> Result<File, Diagnostic> {
    let mut parser = Parser {
        file,
        tokens: lex(file, text)?,
        at: 0,
    };
    parser.file()
}

struct Parser<'a> {
    file: &'a str,
    /// Always ends with [`Token::End`], which is never consumed.
    tokens: Vec<(Token, Position)>,
    at: usize,
}

type Parsed<T> = Result<T, Diagnostic>;

impl Parser<'_> {
    fn peek(&self) -> &Token {
        &self.tokens[self.at].0
    }

    fn position(&self) -> Position {
        self.tokens[self.at].1
    }

    fn advance(&mut self) -> Token {
        let token = self.peek().clone();
        if token != Token::End {
            self.at += 1;
        }
        token
    }

    fn error<T>(&self, position: Position, message: impl Into<String>) -> Parsed<T> {
        Err(Diagnostic::new(self.file, position, message))
    }

    fn expected<T>(&self, what: &str) -> Parsed<T> {
        self.error(
            self.position(),
            format!("expected {what}, found {}", self.peek()),
        )
    }

    fn accept(&mut self, symbol: char) -> bool {
        let found = *self.peek() == Token::Symbol(symbol);
        if found {
            self.at += 1;
        }
        found
    }

    fn expect(&mut self, symbol: char) -> Parsed<()> {
        if self.accept(symbol) {
            Ok(())
        } else {
            self.expected(&format!("`{symbol}`"))
        }
    }

    fn accept_word(&mut self, word: &str) -> bool {
        let found = matches!(self.peek(), Token::Word(found) if found == word);
        if found {
            self.at += 1;
        }
        found
    }

    fn name(&mut self, what: &str) -> Parsed<Name> {
        let position = self.position();
        match self.peek() {
            Token::Word(text) => {
                let text = text.clone();
                self.at += 1;
                Ok(Name { text, position })
            }
            _ => self.expected(what),
        }
    }

    fn number(&mut self, what: &str) -> Parsed<(u64, Position)> {
        let position = self.position();
        match *self.peek() {
            Token::Number(number) => {
                self.at += 1;
                Ok((number, position))
            }
            _ => self.expected(what),
        }
    }

    fn docs(&mut self) -> Docs {
        let mut docs = Vec::new();
        while let Token::Doc(line) = self.peek() {
            docs.push(line.clone());
            self.at += 1;
        }
        docs
    }

    fn file(&mut self) -> Parsed<File> {
        let mut file = File {
            name: self.file.to_string(),
            uses: Vec::new(),
            types: Vec::new(),
            contracts: Vec::new(),
        };
        loop {
            let docs = self.docs();
            let position = self.position();
            if self.accept_word("use") {
                if !file.types.is_empty() || !file.contracts.is_empty() {
                    return self.error(position, "`use` must come before all declarations");
                }
                let position = self.position();
                let Token::Text(name) = self.peek().clone() else {
                    return self.expected("a file name such as \"common.sidl\"");
                };
                self.at += 1;
                self.expect(';')?;
                if file.uses.iter().any(|import| import.file == name) {
                    return self.error(position, format!("\"{name}\" is already imported"));
                }
                file.uses.push(Use {
                    file: name,
                    position,
                });
            } else if self.accept_word("contract") {
                file.contracts.push(self.contract(docs)?);
            } else if let Some(declaration) = self.type_declaration(docs)? {
                file.types.push(declaration);
            } else if *self.peek() == Token::End {
                // A comment block without a declaration describes the file.
                return Ok(file);
            } else {
                return self
                    .expected("`use`, `contract`, `struct`, `enum`, `union`, `error` or end");
            }
        }
    }

    fn type_declaration(&mut self, docs: Docs) -> Parsed<Option<TypeDecl>> {
        let keyword = match self.peek() {
            Token::Word(word) if ["struct", "enum", "error", "union"].contains(&word.as_str()) => {
                word.clone()
            }
            _ => return Ok(None),
        };
        self.at += 1;
        let name = self.name("a type name")?;
        self.expect('{')?;
        let kind = match keyword.as_str() {
            "struct" => TypeKind::Struct(self.fields('}')?),
            "enum" => TypeKind::Enum(self.variants(false)?),
            "error" => TypeKind::Error(self.variants(false)?),
            _ => TypeKind::Union(self.variants(true)?),
        };
        Ok(Some(TypeDecl { docs, name, kind }))
    }

    /// `name: type, …` up to and including `close`; the last comma is
    /// optional.
    fn fields(&mut self, close: char) -> Parsed<Vec<Field>> {
        let mut fields = Vec::new();
        loop {
            let docs = self.docs();
            if self.accept(close) {
                return Ok(fields);
            }
            let name = self.name(&format!("a name or `{close}`"))?;
            self.expect(':')?;
            let ty = self.parse_type(0)?;
            fields.push(Field { docs, name, ty });
            if !self.accept(',') {
                if !self.accept(close) {
                    return self.expected(&format!("`,` or `{close}`"));
                }
                return Ok(fields);
            }
        }
    }

    fn variants(&mut self, payloads: bool) -> Parsed<Vec<Variant>> {
        let mut variants = Vec::new();
        loop {
            let docs = self.docs();
            if self.accept('}') {
                return Ok(variants);
            }
            let name = self.name("a variant or `}`")?;
            let payload = if payloads && self.accept('(') {
                let ty = self.parse_type(0)?;
                self.expect(')')?;
                Some(ty)
            } else {
                None
            };
            variants.push(Variant {
                docs,
                name,
                payload,
            });
            if !self.accept(',') {
                if !self.accept('}') {
                    return self.expected("`,` or `}`");
                }
                return Ok(variants);
            }
        }
    }

    fn parse_type(&mut self, depth: u32) -> Parsed<Type> {
        let position = self.position();
        if depth == MAX_TYPE_DEPTH {
            return self.error(position, "type is nested too deeply");
        }
        if self.accept('[') {
            let element_position = self.position();
            let Type::Scalar(element) = self.parse_type(depth + 1)? else {
                return self.error(element_position, "fixed arrays hold scalars only");
            };
            self.expect(';')?;
            let (length, length_position) = self.number("the array length")?;
            self.expect(']')?;
            if !(1..=4096).contains(&length) {
                return self.error(length_position, "array length must be 1 to 4096");
            }
            return Ok(Type::Array(element, length as usize));
        }
        if *self.peek() == Token::Symbol('(') {
            return self.error(
                position,
                "a tuple is only allowed as the result of a method; declare a struct",
            );
        }
        let name = self.name("a type")?;
        let ty = match name.text.as_str() {
            "bool" => Type::Scalar(Scalar::Bool),
            "u8" => Type::Scalar(Scalar::U8),
            "u16" => Type::Scalar(Scalar::U16),
            "u32" => Type::Scalar(Scalar::U32),
            "u64" => Type::Scalar(Scalar::U64),
            "i32" => Type::Scalar(Scalar::I32),
            "i64" => Type::Scalar(Scalar::I64),
            "f32" => Type::Scalar(Scalar::F32),
            "f64" => Type::Scalar(Scalar::F64),
            "string" => Type::String,
            "bytes" => Type::Bytes,
            "memory" => Type::Capability(Capability::Memory),
            "channel" => Type::Capability(Capability::Channel),
            "event" => Type::Capability(Capability::Event),
            "domain" => Type::Capability(Capability::Domain),
            "thread" => Type::Capability(Capability::Thread),
            "port" => Type::Capability(Capability::Port),
            "interrupt" => Type::Capability(Capability::Interrupt),
            "io_ports" => Type::Capability(Capability::IoPorts),
            "authority" => Type::Capability(Capability::Authority),
            "lease" => Type::Capability(Capability::Lease),
            "handle" => Type::Capability(Capability::Any),
            "client" | "server" => {
                self.expect('<')?;
                let contract = self.name("a contract name")?;
                self.expect('>')?;
                if name.text == "client" {
                    Type::Client(contract)
                } else {
                    Type::Server(contract)
                }
            }
            "list" | "option" => {
                self.expect('<')?;
                let element = Box::new(self.parse_type(depth + 1)?);
                self.expect('>')?;
                if name.text == "list" {
                    Type::List(element)
                } else {
                    Type::Option(element)
                }
            }
            text if text.starts_with(|c: char| c.is_ascii_uppercase()) => Type::Named(name),
            text => return self.error(position, format!("unknown type `{text}`")),
        };
        Ok(ty)
    }

    fn contract(&mut self, docs: Docs) -> Parsed<Contract> {
        let mut segments = vec![self.name("a contract name")?];
        while self.accept('.') {
            segments.push(self.name("the next part of the contract name")?);
        }
        let full_name = segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join(".");
        let name = segments.swap_remove(segments.len() - 1);
        if !self.accept_word("version") {
            return self.expected("`version`");
        }
        let (version, version_position) = self.number("the version number")?;
        let version = match u32::try_from(version) {
            Ok(version) if version > 0 => version,
            _ => return self.error(version_position, "version must be 1 or higher"),
        };
        self.expect('{')?;
        let mut contract = Contract {
            docs,
            full_name,
            name,
            version,
            types: Vec::new(),
            methods: Vec::new(),
            events: Vec::new(),
        };
        loop {
            let docs = self.docs();
            if self.accept('}') {
                return Ok(contract);
            }
            if self.accept_word("method") {
                let method = self.method(docs)?;
                contract.methods.push(method);
            } else if self.accept_word("oneway") {
                let name = self.name("a message name")?;
                self.expect('(')?;
                let parameters = self.fields(')')?;
                if matches!(self.peek(), Token::Arrow | Token::Symbol('!')) {
                    return self
                        .expected("`;` (a oneway message has neither a result nor an error)");
                }
                self.expect(';')?;
                contract.methods.push(Method {
                    docs,
                    name,
                    parameters,
                    kind: MethodKind::Oneway,
                });
            } else if self.accept_word("event") {
                let name = self.name("an event name")?;
                self.expect('(')?;
                let parameters = self.fields(')')?;
                self.expect(';')?;
                contract.events.push(Event {
                    docs,
                    name,
                    parameters,
                });
            } else if let Some(declaration) = self.type_declaration(docs)? {
                contract.types.push(declaration);
            } else {
                return self.expected("`method`, `oneway`, `event`, a type declaration or `}`");
            }
        }
    }

    fn method(&mut self, docs: Docs) -> Parsed<Method> {
        let name = self.name("a method name")?;
        self.expect('(')?;
        let parameters = self.fields(')')?;
        let result = if *self.peek() == Token::Arrow {
            self.advance();
            let position = self.position();
            if self.accept('(') {
                let fields = self.fields(')')?;
                if fields.is_empty() {
                    return self.error(position, "empty result; leave out the `->`");
                }
                ResultType::Named(fields)
            } else {
                ResultType::Single(self.parse_type(0)?)
            }
        } else {
            ResultType::None
        };
        let error = if self.accept('!') {
            Some(self.name("an error type")?)
        } else {
            None
        };
        self.expect(';')?;
        Ok(Method {
            docs,
            name,
            parameters,
            kind: MethodKind::Call { result, error },
        })
    }
}
