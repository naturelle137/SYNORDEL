use super::*;

fn compile_files(files: &[(&str, &str)]) -> Result<Output, Diagnostic> {
    compile(files[0].0, &mut |name| {
        files
            .iter()
            .find(|(file, _)| *file == name)
            .map(|(_, text)| text.to_string())
            .ok_or_else(|| "no such file".to_string())
    })
}

/// Message for a single file `t.sidl`, without the file name.
fn error(text: &str) -> String {
    let message = compile_files(&[("t.sidl", text)])
        .expect_err("must be rejected")
        .to_string();
    message.strip_prefix("t.sidl:").unwrap().to_string()
}

#[test]
fn syntax_errors_name_the_place() {
    assert_eq!(
        error("struct A {\n    x u32,\n}"),
        "2:7: expected `:`, found `u32`"
    );
    assert_eq!(
        error("struct A { x: u32 y: u32 }"),
        "1:19: expected `,` or `}`, found `y`"
    );
    assert_eq!(
        error("enum E { A, B"),
        "1:14: expected `,` or `}`, found end of file"
    );
    assert_eq!(error("struct Ä {}"), "1:8: unexpected character `Ä`");
    assert_eq!(error("/* x */"), "1:1: unexpected character `/`");
    assert_eq!(error("use \"x"), "1:5: missing closing `\"`");
    assert_eq!(
        error("contract a.B version 0 {}"),
        "1:22: version must be 1 or higher"
    );
    assert_eq!(
        error("contract a.B version 1 { oneway x() -> u32; }"),
        "1:37: expected `;` (a oneway message has neither a result nor an error), found `->`"
    );
    assert_eq!(
        error("struct A { x: list<(a: u32, b: u32)> }"),
        "1:20: a tuple is only allowed as the result of a method; declare a struct"
    );
    assert_eq!(
        error("struct A { x: [string; 3] }"),
        "1:16: fixed arrays hold scalars only"
    );
    assert_eq!(
        error("struct A { x: [u8; 0] }"),
        "1:20: array length must be 1 to 4096"
    );
    let deep = format!(
        "struct A {{ x: {}u8{} }}",
        "list<".repeat(99),
        ">".repeat(99)
    );
    assert_eq!(error(&deep), "1:55: type is nested too deeply");
}

#[test]
fn semantic_errors_name_the_place() {
    let cases = [
        ("struct A { x: Foo }", "1:15: unknown type `Foo`"),
        ("struct A { x: u128 }", "1:15: unknown type `u128`"),
        (
            "struct A { x: u8, x: u8 }",
            "1:19: `x` is already declared (line 1)",
        ),
        (
            "struct A { x: u8 }\nenum A { B }",
            "2:6: `A` is already declared (line 1)",
        ),
        (
            "struct a { x: u8 }",
            "1:8: `a` must be written in PascalCase",
        ),
        (
            "struct A { xY: u8 }",
            "1:12: `xY` must be written in snake_case",
        ),
        (
            "struct A { x: option<A> }",
            "1:8: `A` contains itself and has no finite size; use a `list`",
        ),
        (
            "struct A { x: B }\nunion B { C(A) }",
            "1:8: `A` contains itself and has no finite size; use a `list`",
        ),
        ("struct A {}", "1:8: `A` is empty"),
        (
            "contract a.B version 1 { struct Client { x: u8 } }",
            "1:33: `Client` is generated for every contract",
        ),
        (
            "contract a.B version 1 { method events(); }",
            "1:33: `events` is generated for every client",
        ),
        (
            "contract a.B version 1 { method x(); method x_sync(); }",
            "1:45: `x_sync` is already declared (line 1)",
        ),
        (
            "contract a.B version 1 { method x(cx: u8); }",
            "1:35: `cx` is reserved",
        ),
        (
            "contract a.B version 1 { method x() ! E; }",
            "1:39: unknown error `E`",
        ),
        (
            "enum E { A }\ncontract a.B version 1 { method x() ! E; }",
            "2:39: `E` is not declared with `error`",
        ),
        (
            "contract a.B version 1 { method x(b: B); }",
            "1:38: `B` is a contract; write `client<B>`",
        ),
        (
            "contract a.B version 1 { method x(b: client<C>); }",
            "1:45: unknown contract `C`",
        ),
        (
            "struct S { x: u8 }\ncontract a.B version 1 { struct S { x: u8 } }",
            "2:33: `S` is already declared (line 1)",
        ),
        (
            "contract a.B version 1 { method x() -> (a: u8); struct XResult { a: u8 } }",
            "1:33: `XResult` is already declared (line 1)",
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(error(text), expected, "{text}");
    }
}

#[test]
fn imports_are_checked() {
    let missing = compile_files(&[("a.sidl", "\nuse \"b.sidl\";")]).unwrap_err();
    assert_eq!(
        missing.to_string(),
        "a.sidl:2:5: cannot read \"b.sidl\": no such file"
    );
    let circular =
        compile_files(&[("a.sidl", "use \"b.sidl\";"), ("b.sidl", "use \"a.sidl\";")]).unwrap_err();
    assert_eq!(
        circular.to_string(),
        "b.sidl:1:5: circular import: a.sidl -> b.sidl -> a.sidl"
    );
    let inside = compile_files(&[
        ("a.sidl", "use \"b.sidl\";"),
        ("b.sidl", "struct A { x: B }"),
    ])
    .unwrap_err();
    assert_eq!(inside.to_string(), "b.sidl:1:15: unknown type `B`");
    let clash = compile_files(&[
        ("a.sidl", "use \"b.sidl\";\nuse \"c.sidl\";"),
        ("b.sidl", "struct A { x: u8 }"),
        ("c.sidl", "struct A { x: u8 }"),
    ])
    .unwrap_err();
    assert_eq!(
        clash.to_string(),
        "a.sidl:2:5: `A` is already imported from \"b.sidl\""
    );
    let path = compile_files(&[("a.sidl", "use \"../b.sidl\";")]).unwrap_err();
    assert_eq!(
        path.to_string(),
        "a.sidl:1:5: file name \"../b.sidl\" must have the form `lower_case.sidl`"
    );
    // Only direct imports are visible.
    let indirect = compile_files(&[
        ("a.sidl", "use \"b.sidl\";\nstruct X { x: C }"),
        ("b.sidl", "use \"c.sidl\";"),
        ("c.sidl", "struct C { x: u8 }"),
    ])
    .unwrap_err();
    assert_eq!(indirect.to_string(), "a.sidl:2:15: unknown type `C`");
}

#[test]
fn imported_types_refer_to_the_shared_crate() {
    let output = compile_files(&[
        ("a.sidl", "use \"b.sidl\";\nstruct X { type: C }"),
        ("b.sidl", "struct C { x: u8 }"),
    ])
    .unwrap();
    assert!(
        output
            .code
            .contains("pub r#type: ::synordel_contracts::b::C,")
    );
    assert_eq!(output.files, ["a.sidl", "b.sidl"]);
}

#[test]
fn contract_id_covers_name_and_version() {
    let id = |text: &str| parser::parse("t.sidl", text).unwrap().contracts[0].id();
    // FNV-1a of "a" followed by 01 00 00 00, computed independently.
    assert_eq!(id("contract a version 1 {}"), {
        let mut hash = 0x811c_9dc5u32;
        for byte in [b'a', 1, 0, 0, 0] {
            hash = (hash ^ byte as u32).wrapping_mul(16_777_619);
        }
        hash
    });
    assert_ne!(id("contract a version 1 {}"), id("contract a version 2 {}"));
}

#[test]
fn names_are_converted() {
    assert_eq!(check::snake_case("ObjectStore"), "object_store");
    assert_eq!(check::snake_case("PciBus"), "pci_bus");
    assert_eq!(check::snake_case("IOPorts"), "io_ports");
    assert_eq!(check::pascal_case("close_requested"), "CloseRequested");
}

/// Truncated and mutated files must produce a message, never a panic.
#[test]
fn damaged_input_never_panics() {
    let directory = find_contracts_dir(Path::new(env!("CARGO_MANIFEST_DIR")), "common.sidl")
        .expect("contracts directory");
    let load = |name: &str| std::fs::read_to_string(directory.join(name)).unwrap();
    let text = load("example.sidl");
    let common = load("common.sidl");
    let mut seed = 1u32;
    for index in 0..3000 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let mut damaged: Vec<char> = text.chars().collect();
        let at = (seed >> 8) as usize % damaged.len();
        match index % 3 {
            0 => damaged.truncate(at),
            1 => damaged[at] = "{}<>();,:!\"x9 ".chars().nth(seed as usize % 14).unwrap(),
            _ => drop(damaged.remove(at)),
        }
        let damaged: String = damaged.into_iter().collect();
        let _ = compile_files(&[("example.sidl", &damaged), ("common.sidl", &common)]);
    }
}
