//! Which existing definition does a name on a changed line mean?
//!
//! The benchmark must not count `url` as needed because *some* definition is called
//! `url`. A use counts only when the syntax ties it to a definition: the same file, an
//! import, the same package, `self`, an imported module, or a named type. Anything that
//! would need type inference (`obj.name` on a plain variable) is counted as unresolved,
//! never guessed.

use crate::codemod::{is_local_binding, member_object};
use crate::index::{Index, SymId};
use crate::lang::{self, Lang, SymKind};
use crate::parse::{index_source, FileIndex};
use std::collections::{BTreeSet, HashSet};
use tree_sitter::Node;

#[derive(Debug, Default)]
pub struct Uses {
    /// Each use is one or more definitions, any of which satisfies it (one function
    /// written once per platform, say). Sorted, without duplicates.
    pub found: BTreeSet<Vec<SymId>>,
    /// Names some definition has, but whose meaning here could not be established.
    pub unresolved: BTreeSet<String>,
}

fn split_words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')).filter(|w| !w.is_empty())
}

/// Path components that name a module: no extension, no `index` / `__init__` / `mod`.
fn module_path(path: &str) -> Vec<&str> {
    let stem = match path.rsplit_once('/') {
        Some((_, f)) => path.len() - f.len() + f.rfind('.').unwrap_or(f.len()),
        None => path.rfind('.').unwrap_or(path.len()),
    };
    let mut v: Vec<&str> = path[..stem].split('/').collect();
    if v.len() > 1 && matches!(v.last(), Some(&("index" | "__init__" | "mod" | "lib" | "main"))) {
        v.pop();
    }
    v
}

fn dir(path: &str) -> &str {
    path.rsplit_once('/').map(|x| x.0).unwrap_or("")
}

/// A package is a directory: its files see each other's top-level names without importing.
fn package_scoped(l: Lang) -> bool {
    matches!(l, Lang::Go | Lang::Java | Lang::CSharp)
}

fn is_function(k: &str) -> bool {
    k.contains("function") || k.contains("method") || k.contains("closure") || k.contains("lambda")
}

/// `./x` or `../x` in a quoted module path, joined to the importing file's directory.
fn relative_module(statement: &str, from: &str) -> Option<String> {
    let q = statement.split(['\'', '"', '`']).find(|q| q.starts_with("./") || q.starts_with("../"))?;
    let mut at: Vec<&str> = dir(from).split('/').filter(|c| !c.is_empty()).collect();
    for c in q.split('/') {
        match c {
            "." | "" => {}
            ".." => {
                at.pop()?;
            }
            c => at.push(c),
        }
    }
    Some(at.join("/"))
}

struct ImportStmt<'a> {
    words: HashSet<&'a str>,
    /// For a relative path, the one module it can mean.
    module: Option<String>,
}

struct Resolver<'a> {
    ix: &'a Index,
    path: &'a str,
    lang: Lang,
    code: &'a str,
    new: &'a FileIndex,
    imports: Vec<ImportStmt<'a>>,
}

impl<'a> Resolver<'a> {
    fn text(&self, n: Node) -> &'a str {
        &self.code[n.byte_range()]
    }

    fn top_level(&self, name: &str) -> Vec<SymId> {
        let free = |id: &SymId| {
            let s = self.ix.sym(*id);
            // `const path = require('path')` is an import, not a definition.
            let import = s.kind == SymKind::Var && s.refs.iter().any(|r| r == "require");
            s.parent.is_none() && s.qual == s.name && !import
        };
        self.ix.defs.get(name).map(|v| v.iter().copied().filter(free).collect()).unwrap_or_default()
    }

    /// Top-level `name` in the module an import statement points at.
    fn through_import(&self, name: &str, import: &ImportStmt) -> Vec<SymId> {
        let words = &import.words;
        let all: Vec<SymId> = self.top_level(name).into_iter().filter(|id| self.ix.file(*id).path != self.path).collect();
        if let Some(m) = &import.module {
            let exact: Vec<SymId> = all
                .iter()
                .copied()
                .filter(|id| {
                    let p = &self.ix.file(*id).path;
                    p == m || p.rsplit_once('.').map(|x| x.0 == m).unwrap_or(false) || module_path(p).join("/") == *m
                })
                .collect();
            if !exact.is_empty() {
                return exact;
            }
        }
        let score = |id: &SymId| {
            let p = module_path(&self.ix.file(*id).path);
            let direct = p.last().map(|l| *l != name && words.contains(l)).unwrap_or(false)
                // `from pkg.thing import thing`, where file and name agree.
                || (p.last() == Some(&name) && p.len() > 1 && words.contains(p[p.len() - 2]));
            (direct, p.iter().filter(|c| words.contains(*c)).count())
        };
        let best = all.iter().map(&score).max().unwrap_or((false, 0));
        if best.1 == 0 {
            return Vec::new(); // an outside package that happens to export the same name
        }
        let hits: Vec<SymId> = all.iter().copied().filter(|id| score(id) == best).collect();
        // Several in one file are overloads of one function. Re-exported (`from pkg import
        // Thing`): accept only when no other file has the name.
        let one_file = |v: &[SymId]| v.iter().all(|id| id.0 == v[0].0);
        if best.0 && one_file(&hits) || !best.0 && one_file(&all) {
            hits
        } else {
            Vec::new()
        }
    }

    /// Is `name` a parameter or variable of a function around `n`?
    fn shadowed(&self, n: Node, name: &str) -> bool {
        let mut cur = n.parent();
        while let Some(a) = cur {
            if is_function(a.kind()) {
                let mut stack = vec![a];
                while let Some(x) = stack.pop() {
                    if x.child_count() == 0 && x.kind().ends_with("identifier") && self.text(x) == name && is_local_binding(x) {
                        return true;
                    }
                    let mut c = x.walk();
                    stack.extend(x.children(&mut c));
                }
            }
            cur = a.parent();
        }
        false
    }

    fn bare(&self, n: Node, name: &str) -> Vec<SymId> {
        if self.shadowed(n, name) {
            return Vec::new();
        }
        // Languages where `f()` inside a class can mean `this.f()`.
        if matches!(self.lang, Lang::Ruby | Lang::Java | Lang::CSharp | Lang::Cpp | Lang::Dart) {
            let own = self.own_member(n, name);
            if !own.is_empty() {
                return own;
            }
        }
        let top = self.top_level(name);
        let here: Vec<SymId> = top.iter().copied().filter(|id| self.ix.file(*id).path == self.path).collect();
        if !here.is_empty() {
            return here;
        }
        for import in self.imports.iter().filter(|i| i.words.contains(name)) {
            let hits = self.through_import(name, import);
            if !hits.is_empty() {
                return hits;
            }
        }
        if package_scoped(self.lang) {
            return top
                .into_iter()
                .filter(|id| dir(&self.ix.file(*id).path) == dir(self.path) && self.ix.file(*id).lang == self.lang)
                .collect();
        }
        // One shared namespace once a header or file is loaded.
        if matches!(self.lang, Lang::C | Lang::Cpp | Lang::Ruby) && top.len() == 1 {
            return top;
        }
        Vec::new()
    }

    /// Member `name` of the type `id`, or of a type it names (its bases, embedded types).
    fn member(&self, id: SymId, name: &str, depth: usize) -> Vec<SymId> {
        let (f, s) = (self.ix.file(id), self.ix.sym(id));
        let want = format!("{}.{name}", s.qual);
        // Go methods and Rust impls may live apart from the type, in the same directory.
        let own: Vec<SymId> = self
            .ix
            .defs
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|m| {
                self.ix.sym(*m).qual == want && (m.0 == id.0 || (package_scoped(self.lang) && dir(&self.ix.file(*m).path) == dir(&f.path)))
            })
            .collect();
        if !own.is_empty() || depth == 0 {
            return own;
        }
        for r in &s.refs {
            for b in self.type_named(r, &f.path) {
                if b != id {
                    let hits = self.member(b, name, depth - 1);
                    if !hits.is_empty() {
                        return hits;
                    }
                }
            }
        }
        Vec::new()
    }

    /// A class or type by name: same file or package first, then the only one in the repository.
    fn type_named(&self, name: &str, from: &str) -> Vec<SymId> {
        let types: Vec<SymId> =
            self.top_level(name).into_iter().filter(|id| matches!(self.ix.sym(*id).kind, SymKind::Container | SymKind::Type)).collect();
        for near in [
            types.iter().copied().filter(|id| self.ix.file(*id).path == from).collect::<Vec<_>>(),
            types.iter().copied().filter(|id| package_scoped(self.lang) && dir(&self.ix.file(*id).path) == dir(from)).collect(),
        ] {
            if !near.is_empty() {
                return near;
            }
        }
        if types.len() == 1 {
            types
        } else {
            Vec::new()
        }
    }

    /// Name of the class (or Go receiver type) whose method encloses `n`.
    fn own_type(&self, n: Node) -> Option<String> {
        let at = self.new.symbol_at(n.start_position().row as u32)?;
        let s = &self.new.symbols[at];
        for a in std::iter::once(at).chain(self.new.ancestors(at)) {
            if self.new.symbols[a].kind == SymKind::Container {
                return Some(self.new.symbols[a].qual.clone());
            }
        }
        s.qual.rsplit_once('.').map(|x| x.0.to_string())
    }

    /// Is `obj` how this method refers to its own object?
    fn is_self(&self, obj: Node, text: &str) -> bool {
        if matches!(text, "self" | "this" | "cls" | "Self") {
            return true;
        }
        if self.lang != Lang::Go {
            return false;
        }
        let mut cur = obj.parent();
        while let Some(a) = cur {
            if a.kind() == "method_declaration" {
                let recv = a.child_by_field_name("receiver").map(|r| self.text(r)).unwrap_or("");
                return split_words(recv).next() == Some(text) && split_words(recv).count() > 1;
            }
            cur = a.parent();
        }
        false
    }

    /// `name` as a member of the class around `n`, inherited ones included.
    fn own_member(&self, n: Node, name: &str) -> Vec<SymId> {
        let Some(own) = self.own_type(n) else { return Vec::new() };
        let leaf = own.rsplit('.').next().unwrap_or(&own);
        self.type_named(leaf, self.path).into_iter().flat_map(|t| self.member(t, name, 4)).collect()
    }

    fn member_use(&self, n: Node, obj: Node, name: &str) -> Vec<SymId> {
        let text = self.text(obj);
        if self.is_self(obj, text) {
            return self.own_member(n, name);
        }
        // Module or type: only the last segment of `a.b.c.name` matters.
        let simple = text.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':'));
        let last = text.rsplit(['.', ':']).next().unwrap_or(text);
        let first = split_words(text).next().unwrap_or(text);
        if !simple || last.is_empty() || self.shadowed(n, first) {
            return Vec::new();
        }
        let imported = self.imports.iter().any(|i| i.words.contains(first));
        if imported {
            let module: Vec<SymId> = self
                .top_level(name)
                .into_iter()
                .filter(|id| {
                    let p = &self.ix.file(*id).path;
                    if self.lang == Lang::Go {
                        dir(p).rsplit('/').next() == Some(last)
                    } else {
                        module_path(p).last() == Some(&last)
                    }
                })
                .collect();
            if !module.is_empty() {
                let one_place = module.iter().map(|id| dir(&self.ix.file(*id).path)).collect::<HashSet<_>>().len() == 1;
                return if one_place { module } else { Vec::new() };
            }
        }
        if obj.child_count() == 0 {
            let types: Vec<SymId> =
                self.bare(obj, last).into_iter().filter(|id| matches!(self.ix.sym(*id).kind, SymKind::Container | SymKind::Type)).collect();
            return types.into_iter().flat_map(|t| self.member(t, name, 4)).collect();
        }
        Vec::new()
    }
}

/// Resolve every name used on `rows` (0-based, inclusive) of `code`, the new text of
/// `path`, against `ix`, the repository before the change.
pub fn uses(ix: &Index, path: &str, code: &str, rows: &[(u32, u32)]) -> Uses {
    let mut out = Uses::default();
    let Some(lang) = Lang::from_path(std::path::Path::new(path)) else { return out };
    let (Some(tree), Some(new)) = (lang.parse(code), index_source(path, lang, code)) else { return out };
    let lines: Vec<&str> = code.lines().collect();
    let statement = |a: u32, b: u32| {
        let text: Vec<&str> = (a..=b).filter_map(|r| lines.get(r as usize).copied()).collect();
        ImportStmt { words: text.iter().flat_map(|l| split_words(l)).collect(), module: relative_module(&text.join("\n"), path) }
    };
    let mut imports: Vec<ImportStmt> = new.imports.iter().map(|i| statement(i.start_row, i.end_row)).collect();
    if matches!(lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx) {
        // `const { a, b } = require('./x')`, possibly over several lines.
        let mut c = tree.root_node().walk();
        for n in tree.root_node().children(&mut c).filter(|n| n.kind().ends_with("_declaration")) {
            if code[n.byte_range()].trim_end_matches(';').trim_end().ends_with(')') && code[n.byte_range()].contains("= require(") {
                imports.push(statement(n.start_position().row as u32, n.end_position().row as u32));
            }
        }
    }
    let r = Resolver { ix, path, lang, code, new: &new, imports };
    let on = |n: Node| {
        let (a, b) = (n.start_position().row as u32, n.end_position().row as u32);
        rows.iter().any(|&(lo, hi)| a <= hi && lo <= b)
    };
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if !on(n) || n.kind().contains("comment") || lang.is_import(n, code) {
            continue;
        }
        if !lang::is_reference(n.kind()) {
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
            continue;
        }
        let name = r.text(n);
        let Some(defs) = ix.defs.get(name) else { continue };
        let Some(p) = n.parent() else { continue };
        let field = |f: &str| p.child_by_field_name(f).map(|x| x.id() == n.id()).unwrap_or(false);
        // The name being defined, a keyword argument or an object key is not a use.
        if (field("name") && (lang.classify(p, code).is_some() || p.kind() == "keyword_argument"))
            || (field("key") && p.kind().starts_with("pair"))
            || is_local_binding(n)
        {
            continue;
        }
        let object = member_object(n).filter(|_| ["property", "attribute", "field", "name", "method"].iter().any(|f| field(f)));
        // `module::name` in Rust and C++.
        let object =
            object.or_else(|| p.child_by_field_name("path").or_else(|| p.child_by_field_name("scope")).filter(|o| o.id() != n.id()));
        let mut hits = match object {
            Some(o) => r.member_use(n, o, name),
            None => r.bare(n, name),
        };
        hits.sort_unstable();
        hits.dedup();
        if hits.is_empty() {
            if !defs.is_empty() {
                out.unresolved.insert(name.to_string());
            }
        } else {
            out.found.insert(hits);
        }
    }
    // A name resolved in one place is not a gap because another use of it was unclear.
    let known: HashSet<&str> = out.found.iter().map(|ids| ix.sym(ids[0]).name.as_str()).collect();
    out.unresolved.retain(|n| !known.contains(n.as_str()));
    out
}
