//! Language registry: grammar, and the node-kind tables that tell the indexer
//! which nodes define symbols, which wrap them, and which are imports.

use tree_sitter::{Language, Node};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Lang {
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    C,
    Cpp,
    Go,
    Rust,
    Ruby,
    CSharp,
    Java,
    Dart,
}

/// What a definition node is, for indexing and rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SymKind {
    /// Function or method. Has a body that the signature view hides.
    Function,
    /// Class, struct with members, impl block, namespace, module. Members are indexed separately.
    Container,
    /// Interface, type alias, enum, plain struct. Shown whole.
    Type,
    /// Module-level constant or variable.
    Var,
}

impl SymKind {
    pub fn label(self) -> &'static str {
        match self {
            SymKind::Function => "function",
            SymKind::Container => "container",
            SymKind::Type => "type",
            SymKind::Var => "var",
        }
    }
}

pub struct Spec {
    pub functions: &'static [&'static str],
    pub containers: &'static [&'static str],
    pub types: &'static [&'static str],
    /// Only indexed outside of function bodies.
    pub vars: &'static [&'static str],
    /// Nodes that wrap a definition (`export`, decorators, templates). The symbol's
    /// span grows to cover them so nothing dangles when it is shown or edited.
    pub wrappers: &'static [&'static str],
    pub imports: &'static [&'static str],
}

const TS: Spec = Spec {
    functions: &[
        "function_declaration",
        "generator_function_declaration",
        "method_definition",
        "function_signature",
        "abstract_method_signature",
    ],
    containers: &["class_declaration", "abstract_class_declaration", "internal_module", "module"],
    types: &["interface_declaration", "type_alias_declaration", "enum_declaration"],
    vars: &["variable_declarator"],
    wrappers: &["export_statement", "lexical_declaration", "variable_declaration", "ambient_declaration"],
    imports: &["import_statement"],
};

const JS: Spec = Spec {
    functions: &["function_declaration", "generator_function_declaration", "method_definition"],
    containers: &["class_declaration"],
    types: &[],
    vars: &["variable_declarator"],
    wrappers: &["export_statement", "lexical_declaration", "variable_declaration"],
    imports: &["import_statement"],
};

const PY: Spec = Spec {
    functions: &["function_definition"],
    containers: &["class_definition"],
    types: &[],
    vars: &["assignment"],
    wrappers: &["decorated_definition", "expression_statement"],
    imports: &["import_statement", "import_from_statement", "future_import_statement"],
};

const C: Spec = Spec {
    functions: &["function_definition", "declaration"],
    containers: &[],
    types: &["struct_specifier", "union_specifier", "enum_specifier", "type_definition"],
    vars: &[],
    wrappers: &[],
    imports: &["preproc_include"],
};

const CPP: Spec = Spec {
    functions: &["function_definition", "declaration", "field_declaration"],
    containers: &["class_specifier", "struct_specifier", "namespace_definition"],
    types: &["union_specifier", "enum_specifier", "type_definition", "alias_declaration", "concept_definition"],
    vars: &[],
    wrappers: &["template_declaration"],
    imports: &["preproc_include", "using_declaration"],
};

const GO: Spec = Spec {
    functions: &["function_declaration", "method_declaration"],
    containers: &[],
    types: &["type_spec", "type_alias"],
    vars: &["const_spec", "var_spec"],
    wrappers: &["type_declaration", "const_declaration", "var_declaration"],
    imports: &["import_declaration"],
};

const RUST: Spec = Spec {
    functions: &["function_item", "function_signature_item"],
    containers: &["impl_item", "trait_item", "mod_item"],
    types: &["struct_item", "enum_item", "union_item", "type_item", "macro_definition"],
    vars: &["const_item", "static_item"],
    wrappers: &[],
    imports: &["use_declaration", "extern_crate_declaration"],
};

const RUBY: Spec = Spec {
    functions: &["method", "singleton_method"],
    containers: &["class", "module", "singleton_class"],
    types: &[],
    vars: &[],
    wrappers: &[],
    imports: &[],
};

const CSHARP: Spec = Spec {
    functions: &[
        "method_declaration",
        "constructor_declaration",
        "destructor_declaration",
        "operator_declaration",
        "conversion_operator_declaration",
    ],
    containers: &["class_declaration", "struct_declaration", "interface_declaration", "record_declaration", "namespace_declaration"],
    types: &["enum_declaration", "delegate_declaration", "property_declaration"],
    vars: &[],
    wrappers: &[],
    imports: &["using_directive"],
};

const JAVA: Spec = Spec {
    functions: &["method_declaration", "constructor_declaration", "compact_constructor_declaration"],
    containers: &["class_declaration", "interface_declaration", "enum_declaration", "record_declaration", "annotation_type_declaration"],
    types: &[],
    vars: &[],
    wrappers: &[],
    imports: &["import_declaration"],
};

const DART: Spec = Spec {
    functions: &["function_declaration", "method_declaration"],
    containers: &["class_declaration", "mixin_declaration", "extension_declaration"],
    types: &["enum_declaration", "type_alias"],
    vars: &[],
    wrappers: &["class_member"],
    imports: &["import_or_export"],
};

impl Lang {
    pub const ALL: [Lang; 12] = [
        Lang::TypeScript,
        Lang::Tsx,
        Lang::JavaScript,
        Lang::Python,
        Lang::C,
        Lang::Cpp,
        Lang::Go,
        Lang::Rust,
        Lang::Ruby,
        Lang::CSharp,
        Lang::Java,
        Lang::Dart,
    ];

    pub fn from_path(p: &std::path::Path) -> Option<Lang> {
        let ext = p.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "js" | "jsx" | "mjs" | "cjs" => Lang::JavaScript,
            "py" | "pyi" => Lang::Python,
            "c" | "h" => Lang::C,
            "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => Lang::Cpp,
            "go" => Lang::Go,
            "rs" => Lang::Rust,
            "rb" => Lang::Ruby,
            "cs" => Lang::CSharp,
            "java" => Lang::Java,
            "dart" => Lang::Dart,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Lang::TypeScript => "typescript",
            Lang::Tsx => "tsx",
            Lang::JavaScript => "javascript",
            Lang::Python => "python",
            Lang::C => "c",
            Lang::Cpp => "cpp",
            Lang::Go => "go",
            Lang::Rust => "rust",
            Lang::Ruby => "ruby",
            Lang::CSharp => "csharp",
            Lang::Java => "java",
            Lang::Dart => "dart",
        }
    }

    pub fn language(self) -> Language {
        match self {
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::C => tree_sitter_c::LANGUAGE.into(),
            Lang::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::Ruby => tree_sitter_ruby::LANGUAGE.into(),
            Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Lang::Java => tree_sitter_java::LANGUAGE.into(),
            Lang::Dart => tree_sitter_dart::LANGUAGE.into(),
        }
    }

    pub fn spec(self) -> &'static Spec {
        match self {
            Lang::TypeScript | Lang::Tsx => &TS,
            Lang::JavaScript => &JS,
            Lang::Python => &PY,
            Lang::C => &C,
            Lang::Cpp => &CPP,
            Lang::Go => &GO,
            Lang::Rust => &RUST,
            Lang::Ruby => &RUBY,
            Lang::CSharp => &CSHARP,
            Lang::Java => &JAVA,
            Lang::Dart => &DART,
        }
    }

    pub fn parse(self, code: &str) -> Option<tree_sitter::Tree> {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&self.language()).ok()?;
        parser.parse(code, None)
    }

    /// Classify a node as a definition. Callers only ask outside function bodies,
    /// so locals never become symbols.
    pub fn classify(self, node: Node, code: &str) -> Option<SymKind> {
        let kind = node.kind();
        let spec = self.spec();
        if spec.functions.contains(&kind) {
            // C/C++ `declaration` / `field_declaration` only count when they declare a function.
            if matches!(kind, "declaration" | "field_declaration") {
                return function_declarator(node).map(|_| SymKind::Function);
            }
            return Some(SymKind::Function);
        }
        if spec.containers.contains(&kind) {
            if kind.ends_with("_specifier") && node.child_by_field_name("body").is_none() {
                return None;
            }
            return Some(SymKind::Container);
        }
        if spec.types.contains(&kind) {
            if kind.ends_with("_specifier") && node.child_by_field_name("body").is_none() {
                return None;
            }
            return Some(SymKind::Type);
        }
        if spec.vars.contains(&kind) {
            match kind {
                "variable_declarator" => {
                    let name = node.child_by_field_name("name")?;
                    if name.kind() != "identifier" {
                        return None;
                    }
                    // Only module-level (or namespace-level) declarations, not ones in `if` blocks.
                    let mut owner = node.parent()?.parent()?;
                    if owner.kind() == "export_statement" {
                        owner = owner.parent()?;
                    }
                    let top = owner.kind() == "program"
                        || (owner.kind() == "statement_block"
                            && owner.parent().map(|p| matches!(p.kind(), "internal_module" | "module")).unwrap_or(false));
                    if !top {
                        return None;
                    }
                    if let Some(v) = node.child_by_field_name("value") {
                        if matches!(v.kind(), "arrow_function" | "function_expression" | "function" | "generator_function") {
                            return Some(SymKind::Function);
                        }
                        if v.kind() == "class" {
                            return Some(SymKind::Container);
                        }
                    }
                    return Some(SymKind::Var);
                }
                "assignment" => {
                    // Python: only `NAME = ...` directly at module or class level.
                    let left = node.child_by_field_name("left")?;
                    if left.kind() != "identifier" {
                        return None;
                    }
                    let stmt = node.parent()?;
                    if stmt.kind() != "expression_statement" {
                        return None;
                    }
                    let owner = stmt.parent()?;
                    if owner.kind() != "module" {
                        return None;
                    }
                    return Some(SymKind::Var);
                }
                _ => return Some(SymKind::Var),
            }
        }
        let _ = code;
        None
    }

    pub fn is_import(self, node: Node, code: &str) -> bool {
        if self.spec().imports.contains(&node.kind()) {
            return true;
        }
        if self == Lang::Rust && node.kind() == "mod_item" && node.child_by_field_name("body").is_none() {
            return true;
        }
        self == Lang::Ruby && node.kind() == "call" && is_ruby_require(node, code)
    }
}

fn is_ruby_require(node: Node, code: &str) -> bool {
    node.child_by_field_name("method").map(|m| matches!(&code[m.byte_range()], "require" | "require_relative" | "load")).unwrap_or(false)
}

/// Follow a C/C++ declarator chain down to the `function_declarator`, if any.
pub fn function_declarator(node: Node) -> Option<Node> {
    let mut cur = node.child_by_field_name("declarator")?;
    for _ in 0..8 {
        if cur.kind() == "function_declarator" {
            return Some(cur);
        }
        cur = cur.child_by_field_name("declarator")?;
    }
    None
}

fn is_identifier_like(kind: &str) -> bool {
    kind.ends_with("identifier")
        || kind == "constant"
        || kind == "name"
        || kind == "destructor_name"
        || kind == "operator_name"
        || kind == "qualified_identifier"
        || kind == "scope_resolution"
}

/// The symbol's own name, or `None` for anonymous definitions.
pub fn definition_name<'a>(lang: Lang, node: Node, code: &'a str) -> Option<&'a str> {
    let text = |n: Node| -> &'a str { &code[n.byte_range()] };
    match node.kind() {
        "impl_item" => {
            let ty = node.child_by_field_name("type")?;
            // `impl<T> Foo<T>` -> `Foo`
            let base = if ty.kind() == "generic_type" { ty.child_by_field_name("type").unwrap_or(ty) } else { ty };
            return Some(text(base));
        }
        "assignment" => return node.child_by_field_name("left").map(text),
        "function_definition" | "declaration" | "field_declaration" if matches!(lang, Lang::C | Lang::Cpp) => {
            let fd = function_declarator(node)?;
            let mut d = fd.child_by_field_name("declarator")?;
            if d.kind() == "qualified_identifier" {
                // `Foo::bar` -> `bar` (qualified name is built from the scope)
                if let Some(n) = d.child_by_field_name("name") {
                    d = n;
                }
            }
            return Some(text(d));
        }
        _ => {}
    }
    if let Some(n) = node.child_by_field_name("name") {
        if is_identifier_like(n.kind()) || lang == Lang::Ruby {
            return Some(text(n));
        }
    }
    // Dart and friends keep the name inside a signature child.
    let mut queue = std::collections::VecDeque::new();
    let mut cursor = node.walk();
    for c in node.named_children(&mut cursor) {
        if node.child_by_field_name("body").map(|b| b.id()) != Some(c.id()) {
            queue.push_back((c, 1));
        }
    }
    while let Some((n, depth)) = queue.pop_front() {
        if let Some(name) = n.child_by_field_name("name") {
            if is_identifier_like(name.kind()) {
                return Some(text(name));
            }
        }
        if depth < 3 {
            let mut c2 = n.walk();
            for c in n.named_children(&mut c2) {
                queue.push_back((c, depth + 1));
            }
        }
    }
    None
}

/// Extra qualifier a definition carries itself (Go receivers, C++ `Foo::bar`).
pub fn self_qualifier<'a>(lang: Lang, node: Node, code: &'a str) -> Option<&'a str> {
    match (lang, node.kind()) {
        (Lang::Go, "method_declaration") => {
            let recv = node.child_by_field_name("receiver")?;
            find_descendant(recv, "type_identifier").map(|n| &code[n.byte_range()])
        }
        (Lang::Cpp, "function_definition") => {
            let fd = function_declarator(node)?;
            let d = fd.child_by_field_name("declarator")?;
            if d.kind() == "qualified_identifier" {
                d.child_by_field_name("scope").map(|s| &code[s.byte_range()])
            } else {
                None
            }
        }
        _ => None,
    }
}

fn find_descendant<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    if node.kind() == kind {
        return Some(node);
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if let Some(f) = find_descendant(ch, kind) {
            return Some(f);
        }
    }
    None
}

/// Body node whose interior the signature view hides.
pub fn body_of<'t>(node: Node<'t>) -> Option<Node<'t>> {
    if node.kind() == "variable_declarator" {
        let v = node.child_by_field_name("value")?;
        return v.child_by_field_name("body");
    }
    node.child_by_field_name("body")
}

/// Grow a definition node to the outermost wrapper that belongs only to it.
pub fn span_node<'t>(lang: Lang, node: Node<'t>) -> Node<'t> {
    let wrappers = lang.spec().wrappers;
    let mut cur = node;
    while let Some(p) = cur.parent() {
        if !wrappers.contains(&p.kind()) {
            break;
        }
        // Do not swallow siblings: `const a = 1, b = 2` keeps per-declarator spans.
        let mut c = p.walk();
        let same = p.named_children(&mut c).filter(|n| n.kind() == cur.kind()).count();
        if same > 1 {
            break;
        }
        cur = p;
    }
    cur
}

/// Does this identifier node count as a reference to a name?
pub fn is_reference(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "type_identifier"
            | "property_identifier"
            | "field_identifier"
            | "shorthand_property_identifier"
            | "constant"
            | "namespace_identifier"
            | "package_identifier"
            | "scoped_type_identifier"
    )
}

pub fn is_comment_like(kind: &str) -> bool {
    kind.contains("comment")
        || kind == "attribute_item"
        || kind == "decorator"
        || kind == "attribute_list"
        || kind == "annotation"
        || kind == "marker_annotation"
}
