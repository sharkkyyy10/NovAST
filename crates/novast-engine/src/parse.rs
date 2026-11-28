//! Single-file indexing: definitions, their spans, the rows a signature view hides,
//! and the names each definition references.

use crate::lang::{self, Lang, SymKind};
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Symbol {
    pub name: String,
    /// Dotted path through enclosing containers, e.g. `Server.handle`.
    pub qual: String,
    pub kind: SymKind,
    pub start_byte: u32,
    /// Start of the declaration itself, after leading comments/attributes.
    pub decl_byte: u32,
    pub end_byte: u32,
    /// Span rows, 0-based inclusive. Includes wrappers (`export`, decorators) and
    /// directly preceding doc comments / attributes.
    pub start_row: u32,
    pub end_row: u32,
    /// Rows hidden by the signature view (function bodies, container interiors).
    pub hide: Option<(u32, u32)>,
    pub parent: Option<u32>,
    /// Distinct names referenced inside this symbol (excluding nested symbols).
    pub refs: Vec<String>,
}

impl Symbol {
    pub fn rows(&self) -> std::ops::RangeInclusive<u32> {
        self.start_row..=self.end_row
    }
    pub fn contains_row(&self, row: u32) -> bool {
        self.start_row <= row && row <= self.end_row
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Import {
    pub start_row: u32,
    pub end_row: u32,
    pub names: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FileIndex {
    pub path: String,
    pub lang: Lang,
    pub lines: u32,
    pub symbols: Vec<Symbol>,
    pub imports: Vec<Import>,
    /// Names referenced by module-level code outside any symbol.
    pub file_refs: Vec<String>,
    /// Row ranges holding nothing but a comment (droppable when compressing).
    pub comment_rows: Vec<(u32, u32)>,
    pub errors: u32,
}

impl FileIndex {
    /// Innermost symbol containing `row`, preferring functions over containers.
    pub fn symbol_at(&self, row: u32) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (i, s) in self.symbols.iter().enumerate() {
            if !s.contains_row(row) {
                continue;
            }
            best = match best {
                None => Some(i),
                Some(b) => {
                    let bs = &self.symbols[b];
                    let narrower = (s.end_row - s.start_row) < (bs.end_row - bs.start_row)
                        || (s.end_row - s.start_row == bs.end_row - bs.start_row && s.start_byte >= bs.start_byte);
                    if narrower {
                        Some(i)
                    } else {
                        Some(b)
                    }
                }
            };
        }
        best
    }

    pub fn ancestors(&self, idx: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut cur = self.symbols[idx].parent;
        while let Some(p) = cur {
            out.push(p as usize);
            cur = self.symbols[p as usize].parent;
        }
        out
    }
}

/// Count syntax errors (ERROR and MISSING nodes).
pub fn error_count(root: Node) -> u32 {
    if !root.has_error() {
        return 0;
    }
    let mut n = 0;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            n += 1;
        }
        if node.has_error() {
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                stack.push(ch);
            }
        }
    }
    n
}

/// First error location as (row, col), 0-based.
pub fn first_errors(root: Node, limit: usize) -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if out.len() >= limit {
            break;
        }
        if node.is_error() || node.is_missing() {
            let p = node.start_position();
            let what = if node.is_missing() { format!("missing `{}`", node.kind()) } else { "unexpected syntax".to_string() };
            out.push((p.row as u32, p.column as u32, what));
            continue;
        }
        if node.has_error() {
            let mut c = node.walk();
            let kids: Vec<Node> = node.children(&mut c).collect();
            for ch in kids.into_iter().rev() {
                stack.push(ch);
            }
        }
    }
    out.sort();
    out
}

#[derive(Clone)]
struct Ctx {
    parent: Option<u32>,
    owner: Option<u32>,
    in_body: bool,
}

struct Builder<'a> {
    lang: Lang,
    code: &'a str,
    symbols: Vec<Symbol>,
    imports: Vec<Import>,
    file_refs: Vec<String>,
    comment_rows: Vec<(u32, u32)>,
}

const MAX_DEPTH: usize = 1500;

/// Receiver names that never point at a definition.
const STOP: &[&str] = &["self", "this", "super", "cls", "Self"];

pub fn index_source(path: &str, lang: Lang, code: &str) -> Option<FileIndex> {
    let tree = lang.parse(code)?;
    let root = tree.root_node();
    let mut b = Builder { lang, code, symbols: Vec::new(), imports: Vec::new(), file_refs: Vec::new(), comment_rows: Vec::new() };
    b.walk(root);
    for s in &mut b.symbols {
        dedup(&mut s.refs);
        let own = s.name.clone();
        s.refs.retain(|r| ref_base(r).0 != own);
    }
    dedup(&mut b.file_refs);
    let lines = code.lines().count().max(1) as u32;
    Some(FileIndex {
        path: path.to_string(),
        lang,
        lines,
        symbols: b.symbols,
        imports: b.imports,
        file_refs: b.file_refs,
        comment_rows: b.comment_rows,
        errors: error_count(root),
    })
}

fn dedup(v: &mut Vec<String>) {
    v.sort_unstable();
    v.dedup();
}

impl<'a> Builder<'a> {
    /// Pre-order walk with an explicit stack, so deeply nested code cannot overflow
    /// the thread stack. Definitions are numbered in the same order a recursive walk would.
    fn walk(&mut self, root: Node) {
        let mut stack: Vec<(Node, Ctx, usize)> = vec![(root, Ctx { parent: None, owner: None, in_body: false }, 0)];
        while let Some((node, ctx, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                continue;
            }
            if let Some(child_ctx) = self.visit(node, &ctx) {
                let mut c = node.walk();
                let kids: Vec<Node> = node.children(&mut c).collect();
                for ch in kids.into_iter().rev() {
                    stack.push((ch, child_ctx.clone(), depth + 1));
                }
            }
        }
    }

    /// Handle one node; returns the context for its children, or `None` to skip them.
    fn visit(&mut self, node: Node, ctx: &Ctx) -> Option<Ctx> {
        if node.kind().contains("comment") {
            // Whole-line comments only: nothing but whitespace around them on their rows.
            let bytes = self.code.as_bytes();
            let ls = self.code[..node.start_byte()].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let le = self.code[node.end_byte()..].find('\n').map(|i| node.end_byte() + i).unwrap_or(self.code.len());
            let before = bytes[ls..node.start_byte()].iter().all(|b| b.is_ascii_whitespace());
            let after = bytes[node.end_byte()..le].iter().all(|b| b.is_ascii_whitespace());
            if before && after {
                self.comment_rows.push((node.start_position().row as u32, end_row(node)));
            }
            return None;
        }
        if !ctx.in_body && self.lang.is_import(node, self.code) {
            let mut names = Vec::new();
            collect_names(node, self.code, &mut names, 0);
            dedup(&mut names);
            self.imports.push(Import { start_row: node.start_position().row as u32, end_row: end_row(node), names });
            return None;
        }
        if !ctx.in_body {
            if let Some(kind) = self.lang.classify(node, self.code) {
                if let Some(idx) = self.define(node, kind, ctx) {
                    return Some(match kind {
                        SymKind::Container => Ctx { parent: Some(idx), owner: Some(idx), in_body: false },
                        _ => Ctx { parent: Some(idx), owner: Some(idx), in_body: true },
                    });
                }
            }
        }
        if lang::is_reference(node.kind()) {
            let name = &self.code[node.byte_range()];
            if name.len() > 1 && name.len() < 80 && !STOP.contains(&name) {
                // `x.name` can only mean a member; record it as `.name` so it never links to free functions.
                let r = if is_member_access(node) { format!(".{name}") } else { name.to_string() };
                match ctx.owner {
                    Some(o) => self.symbols[o as usize].refs.push(r),
                    None => self.file_refs.push(r),
                }
            }
        }
        Some(ctx.clone())
    }

    fn define(&mut self, node: Node, kind: SymKind, ctx: &Ctx) -> Option<u32> {
        let name = lang::definition_name(self.lang, node, self.code)?.trim().to_string();
        if name.is_empty() || name.len() > 200 {
            return None;
        }
        let span = lang::span_node(self.lang, node);
        let (start_byte, start_row) = leading_comments(span);
        let end_row = end_row(span);
        let mut hide = lang::body_of(node).and_then(|b| hidden_rows(node, b, self.code));
        // Small types are their members; only long ones get a signature view.
        if kind == SymKind::Type && end_row - start_row as u32 <= 30 {
            hide = None;
        }
        let mut qual = String::new();
        if let Some(p) = ctx.parent {
            qual.push_str(&self.symbols[p as usize].qual);
            qual.push('.');
        }
        if let Some(q) = lang::self_qualifier(self.lang, node, self.code) {
            qual.push_str(q);
            qual.push('.');
        }
        qual.push_str(&name);
        let idx = self.symbols.len() as u32;
        self.symbols.push(Symbol {
            name,
            qual,
            kind,
            start_byte: start_byte as u32,
            decl_byte: span.start_byte() as u32,
            end_byte: span.end_byte() as u32,
            start_row: start_row as u32,
            end_row,
            hide,
            parent: ctx.parent,
            refs: Vec::new(),
        });
        Some(idx)
    }
}

/// Is `node` the member part of an access like `obj.name` / `obj->name` / `obj::name`-free?
fn is_member_access(node: Node) -> bool {
    let Some(p) = node.parent() else { return false };
    let has_object = ["object", "operand", "expression", "receiver", "argument", "value"]
        .iter()
        .any(|f| p.child_by_field_name(f).map(|o| o.id() != node.id() && o.end_byte() <= node.start_byte()).unwrap_or(false));
    if !has_object {
        return false;
    }
    ["property", "attribute", "field", "name", "method"]
        .iter()
        .any(|f| p.child_by_field_name(f).map(|n| n.id() == node.id()).unwrap_or(false))
}

/// Ref names as stored: bare `name`, or `.name` for member access.
pub fn ref_base(r: &str) -> (&str, bool) {
    match r.strip_prefix('.') {
        Some(b) => (b, true),
        None => (r, false),
    }
}

fn end_row(node: Node) -> u32 {
    let e = node.end_position();
    // A node ending at column 0 really ended on the previous row (trailing newline).
    if e.column == 0 && e.row > node.start_position().row {
        e.row as u32 - 1
    } else {
        e.row as u32
    }
}

/// Extend the start of a span over doc comments / attributes that touch it.
fn leading_comments(span: Node) -> (usize, usize) {
    let mut start_byte = span.start_byte();
    let mut start_row = span.start_position().row;
    let mut prev = span.prev_sibling();
    while let Some(p) = prev {
        if !lang::is_comment_like(p.kind()) {
            break;
        }
        if end_row(p) as usize + 1 < start_row {
            break;
        }
        start_byte = p.start_byte();
        start_row = p.start_position().row;
        prev = p.prev_sibling();
    }
    (start_byte, start_row)
}

/// Interior rows of a body, i.e. what the signature view replaces with `⋮`.
fn hidden_rows(def: Node, body: Node, code: &str) -> Option<(u32, u32)> {
    let bytes = code.as_bytes();
    let brace = bytes.get(body.start_byte()).copied() == Some(b'{');
    let def_start = def.start_position().row as u32;
    let def_end = end_row(def);
    let b_start = body.start_position().row as u32;
    let b_end = end_row(body);
    let lo = if brace { b_start + 1 } else { b_start }.max(def_start + 1);
    // Brace bodies keep their closing row visible; indentation bodies hide to the end.
    let hi = if b_end == def_end && brace { b_end.saturating_sub(1) } else { b_end };
    if lo > hi {
        None
    } else {
        Some((lo, hi))
    }
}

fn collect_names(node: Node, code: &str, out: &mut Vec<String>, depth: usize) {
    if depth > 64 {
        return;
    }
    if lang::is_reference(node.kind()) || node.kind() == "dotted_name" {
        let t = &code[node.byte_range()];
        for part in t.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            if part.len() > 1 {
                out.push(part.to_string());
            }
        }
        if node.kind() == "dotted_name" {
            return;
        }
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        collect_names(ch, code, out, depth + 1);
    }
}

/// Byte offset at the start of each line.
pub fn line_starts(code: &str) -> Vec<usize> {
    let mut v = vec![0];
    for (i, b) in code.bytes().enumerate() {
        if b == b'\n' {
            v.push(i + 1);
        }
    }
    v
}
