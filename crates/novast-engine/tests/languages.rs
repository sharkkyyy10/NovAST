//! Symbol extraction for every supported language.

use novast_engine::lang::{Lang, SymKind};
use novast_engine::parse::{index_source, FileIndex};
use std::path::Path;

fn load(name: &str) -> FileIndex {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    let code = std::fs::read_to_string(&path).unwrap();
    let lang = Lang::from_path(&path).unwrap();
    let fi = index_source(name, lang, &code).unwrap();
    assert_eq!(fi.errors, 0, "{name} should parse cleanly");
    fi
}

fn quals(fi: &FileIndex) -> Vec<&str> {
    fi.symbols.iter().map(|s| s.qual.as_str()).collect()
}

fn sym<'a>(fi: &'a FileIndex, qual: &str) -> &'a novast_engine::parse::Symbol {
    fi.symbols.iter().find(|s| s.qual == qual).unwrap_or_else(|| panic!("{qual} missing; have {:?}", quals(fi)))
}

#[test]
fn typescript() {
    let fi = load("sample.ts");
    for q in ["helper", "run", "Payload", "Server", "Server.handle", "main", "NS", "NS.inner"] {
        sym(&fi, q);
    }
    // `export` is part of the span so nothing dangles when it is shown or removed.
    let run = sym(&fi, "run");
    assert_eq!(run.kind, SymKind::Function);
    assert_eq!((run.start_row, run.end_row), (4, 7));
    // The doc comment belongs to `helper`.
    assert_eq!(sym(&fi, "helper").start_row, 2);
    // Decorators belong to the method.
    assert_eq!(sym(&fi, "Server.handle").start_row, 11);
    assert!(sym(&fi, "Server.handle").refs.contains(&"Payload".to_string()));
    assert!(sym(&fi, "main").refs.contains(&"Server".to_string()));
    // Small interfaces show their members.
    assert_eq!(sym(&fi, "Payload").hide, None);
}

#[test]
fn javascript_skips_block_locals() {
    let fi = load("sample.js");
    assert_eq!(quals(&fi), vec!["main", "handler", "Store", "Store.get"]);
    assert_eq!(sym(&fi, "handler").kind, SymKind::Function);
}

#[test]
fn tsx() {
    let fi = load("sample.tsx");
    assert_eq!(quals(&fi), vec!["Button"]);
}

#[test]
fn python_keeps_methods_and_decorators() {
    let fi = load("sample.py");
    assert_eq!(quals(&fi), vec!["LIMIT", "Foo", "Foo.bar", "Foo.baz", "top"]);
    let foo = sym(&fi, "Foo");
    assert_eq!(foo.start_row, 5, "decorator is part of the class");
    assert_eq!(foo.hide, Some((7, 13)));
    // A body ending in a word like `backend` is still fully hidden.
    assert_eq!(sym(&fi, "Foo.baz").hide, Some((13, 13)));
    assert!(!sym(&fi, "Foo.bar").refs.contains(&"self".to_string()));
    assert_eq!(fi.imports.len(), 2);
}

#[test]
fn rust() {
    let fi = load("sample.rs");
    assert_eq!(quals(&fi), vec!["Thing", "Wrapper", "Wrapper.fmt", "Doer", "Doer.go", "MAX"]);
    assert_eq!(sym(&fi, "Thing").start_row, 2, "doc comment and attribute included");
    assert_eq!(fi.imports.len(), 2, "`use` and `mod x;`");
}

#[test]
fn go_methods_qualified_by_receiver() {
    let fi = load("sample.go");
    assert_eq!(quals(&fi), vec!["Foo", "Doer", "Foo.Run", "main", "Pi"]);
}

#[test]
fn cpp_namespaces_and_out_of_line_methods() {
    let fi = load("sample.cpp");
    for q in ["ns", "ns.Foo", "ns.Foo.run", "ns.Foo.decl", "ns.Foo.decl2", "id", "P"] {
        sym(&fi, q);
    }
}

#[test]
fn c() {
    let fi = load("sample.c");
    assert_eq!(quals(&fi), vec!["P", "add", "add"]);
    assert_eq!(sym(&fi, "P").kind, SymKind::Type);
}

#[test]
fn java() {
    let fi = load("sample.java");
    assert_eq!(quals(&fi), vec!["Foo", "Foo.Foo", "Foo.run"]);
}

#[test]
fn csharp() {
    let fi = load("sample.cs");
    for q in ["N", "N.Foo", "N.Foo.X", "N.Foo.Run", "N.Foo.Twice", "N.IThing", "N.IThing.Do"] {
        sym(&fi, q);
    }
}

#[test]
fn ruby() {
    let fi = load("sample.rb");
    assert_eq!(quals(&fi), vec!["M", "M.Foo", "M.Foo.run", "M.Foo.make"]);
    assert_eq!(fi.imports.len(), 1, "require_relative is an import");
}

#[test]
fn dart() {
    let fi = load("sample.dart");
    for q in ["add", "Foo", "Foo.v", "Foo.run", "Color"] {
        sym(&fi, q);
    }
}

#[test]
fn every_extension_maps_to_a_grammar() {
    for ext in
        ["ts", "mts", "tsx", "js", "jsx", "mjs", "cjs", "py", "pyi", "c", "h", "cpp", "cc", "hpp", "go", "rs", "rb", "cs", "java", "dart"]
    {
        let p = format!("x.{ext}");
        let lang = Lang::from_path(Path::new(&p)).unwrap_or_else(|| panic!("{ext}"));
        assert!(lang.parse("").is_some(), "{ext}");
    }
    assert!(Lang::from_path(Path::new("x.md")).is_none());
}

#[test]
fn deep_nesting_does_not_overflow() {
    let code = format!("const x = {}1{};\n", "[".repeat(5000), "]".repeat(5000));
    let fi = index_source("deep.js", Lang::JavaScript, &code);
    assert!(fi.is_some());
}
