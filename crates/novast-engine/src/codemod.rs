//! Zero-token edits: changes that are pure mechanics and need no model at all.
//!
//! `rename` rewrites the uses of a definition (never text inside strings or comments) in
//! the files that define or reference it. Same-spelled object keys and members of other
//! things are left alone and listed; shadowing locals, collisions with the new name, and
//! new syntax errors refuse the whole batch. `detect_rename` recognizes a past change
//! that was exactly such a rename, so history can say how much work needed 0 tokens.

use crate::lang::{Lang, SymKind};
use crate::parse::error_count;
use crate::weave::FileChange;
use crate::workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use tree_sitter::Node;

pub fn is_identifier(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_alphabetic() || f == '_') && c.all(|x| x.is_alphanumeric() || x == '_')
}

#[derive(Debug, Default)]
struct Scan {
    /// (start, end, replacement needs `old: ` prefix) for every use that means the definition.
    uses: Vec<(usize, usize, bool)>,
    /// Rows of same-spelled names that mean something else (object keys, other members).
    skipped: Vec<u32>,
    /// Row of a local variable or parameter with the same name: a rename would mix them up.
    shadow: Option<u32>,
    /// Row where the new name is already used in this file.
    taken: Option<u32>,
}

fn is_name_leaf(n: Node) -> bool {
    let k = n.kind();
    n.child_count() == 0
        && (k.ends_with("identifier")
            || k == "shorthand_property_identifier_pattern"
            || k == "constant"
            || k == "name"
            || k == "field_name")
}

/// The object of `obj.name`, when `n` is the `name` part.
pub(crate) fn member_object<'t>(n: Node<'t>) -> Option<Node<'t>> {
    let p = n.parent()?;
    ["object", "operand", "expression", "receiver", "argument", "value"]
        .iter()
        .find_map(|f| p.child_by_field_name(f).filter(|o| o.id() != n.id() && o.end_byte() <= n.start_byte()))
}

/// Is `n` a variable or parameter introduced inside a function?
pub(crate) fn is_local_binding(n: Node) -> bool {
    let Some(p) = n.parent() else { return false };
    let k = p.kind();
    if k.contains("parameter") || k == "closure_parameters" || k == "lambda_parameters" {
        // `f(x: T)`: only the pattern/name side binds; default values and types do not.
        return !["type", "value", "return_type"].iter().any(|f| p.child_by_field_name(f).map(|c| c.id() == n.id()).unwrap_or(false));
    }
    let is_field = |f: &str| p.child_by_field_name(f).map(|c| c.id() == n.id()).unwrap_or(false);
    let binds = match k {
        "variable_declarator" => is_field("name") || is_field("declarator"),
        "init_declarator" => is_field("declarator"),
        "let_declaration" | "for_expression" => is_field("pattern"),
        "assignment" | "for_statement" | "for_in_statement" => is_field("left"),
        "array_pattern" | "object_pattern" | "tuple_pattern" | "pattern_list" | "catch_clause" => true,
        "expression_list" => p.parent().map(|g| matches!(g.kind(), "short_var_declaration" | "range_clause")).unwrap_or(false),
        "initialized_identifier" | "initialized_variable_definition" => is_field("name"),
        _ => false,
    };
    if !binds {
        return false;
    }
    let mut cur = p.parent();
    while let Some(a) = cur {
        let k = a.kind();
        if k.contains("function") || k.contains("method") || k.contains("closure") || k.contains("lambda") {
            return true;
        }
        cur = a.parent();
    }
    false
}

/// Classify every leaf spelled `old`. `member` says the definition lives in a class/impl.
fn scan(lang: Lang, code: &str, old: &str, new: &str, member: bool) -> Option<Scan> {
    let tree = lang.parse(code)?;
    let fi = crate::parse::index_source("x", lang, code)?;
    let lines: Vec<&str> = code.lines().collect();
    let imported = |name: &str| {
        fi.imports.iter().any(|i| {
            (i.start_row..=i.end_row)
                .filter_map(|r| lines.get(r as usize))
                .any(|l| l.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == name))
        })
    };
    // In these languages a class member is always reached through an object.
    let members_need_object = matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript | Lang::Python);
    let mut out = Scan::default();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        // Interpolations inside template strings are code; plain string content has no name leaves.
        if n.kind().contains("comment") {
            continue;
        }
        if !is_name_leaf(n) {
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
            continue;
        }
        let text = &code[n.byte_range()];
        let row = n.start_position().row as u32;
        let object = member_object(n);
        if text == new && object.is_none() && out.taken.map(|t| row < t).unwrap_or(true) {
            out.taken = Some(row);
        }
        if text != old {
            continue;
        }
        let parent = n.parent();
        let pk = parent.map(|p| p.kind()).unwrap_or("");
        let is_name_field = parent.and_then(|p| p.child_by_field_name("name")).map(|x| x.id() == n.id()).unwrap_or(false);
        let shorthand = n.kind().starts_with("shorthand_property_identifier");
        // A key such as `{ old: 1 }` or `f(old=1)` names a slot of something else.
        let is_key = (pk == "pair" || pk == "pair_pattern" || pk == "property_signature")
            && parent
                .and_then(|p| p.child_by_field_name("key").or_else(|| p.child_by_field_name("name")))
                .map(|x| x.id() == n.id())
                .unwrap_or(false)
            || (pk == "keyword_argument" && is_name_field);
        if member {
            let is_def = is_name_field && parent.map(|p| lang.classify(p, code).is_some()).unwrap_or(false);
            if object.is_some() || is_def || (!members_need_object && !is_key) {
                if !members_need_object && object.is_none() && is_local_binding(n) {
                    out.shadow = Some(row);
                }
                out.uses.push((n.start_byte(), n.end_byte(), false));
            } else {
                out.skipped.push(row);
            }
            continue;
        }
        if shorthand {
            if n.kind().ends_with("_pattern") {
                out.shadow = Some(row); // `const { old } = x` declares a new variable
            } else {
                out.uses.push((n.start_byte(), n.end_byte(), true));
            }
            continue;
        }
        if let Some(o) = object {
            // `mod.old` is ours only when `mod` was imported; `obj.old` is some other member.
            if o.child_count() == 0 && imported(&code[o.byte_range()]) {
                out.uses.push((n.start_byte(), n.end_byte(), false));
            } else {
                out.skipped.push(row);
            }
            continue;
        }
        if is_key || (n.kind() == "property_identifier") {
            out.skipped.push(row);
            continue;
        }
        if is_local_binding(n) {
            out.shadow = Some(row);
        }
        out.uses.push((n.start_byte(), n.end_byte(), false));
    }
    out.uses.sort_unstable();
    out.skipped.sort_unstable();
    Some(out)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RenamePlan {
    pub changes: Vec<FileChange>,
    pub occurrences: usize,
    /// Definitions spelled `old` that were renamed (file::qual).
    pub definitions: Vec<String>,
    /// Same-spelled names left alone (object keys, members of other things): `path:line`.
    pub left_alone: Vec<String>,
}

/// Plan renaming `old` to `new` across the workspace. `only` limits the definitions to
/// one file when the name is defined in several places.
pub fn rename(ws: &Workspace, old: &str, new: &str, only: Option<&str>) -> Result<RenamePlan, String> {
    if !is_identifier(old) || !is_identifier(new) {
        return Err(format!("`{old}` → `{new}`: both must be plain identifiers"));
    }
    if old == new {
        return Err("old and new names are the same".into());
    }
    let ix = &ws.index;
    let defs: Vec<_> = ix
        .defs
        .get(old)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|id| only.map(|f| ix.file(*id).path == f).unwrap_or(true))
        .collect();
    if defs.is_empty() {
        return Err(format!("no definition named `{old}`{}", only.map(|f| format!(" in {f}")).unwrap_or_default()));
    }
    let def_files: BTreeSet<&str> = defs.iter().map(|id| ix.file(*id).path.as_str()).collect();
    let all_defs: BTreeSet<&str> = ix.defs.get(old).map(|v| v.iter().map(|id| ix.file(*id).path.as_str()).collect()).unwrap_or_default();
    if only.is_none() && all_defs.len() > 1 {
        return Err(format!(
            "`{old}` is defined in {} files ({}); pass --file to choose one",
            all_defs.len(),
            all_defs.iter().copied().collect::<Vec<_>>().join(", ")
        ));
    }
    if ix.defs.contains_key(new) {
        return Err(format!("`{new}` is already defined; renaming would merge two names"));
    }
    // Files to touch: the definitions' files, and files whose code references `old`.
    let mut files: BTreeSet<String> = def_files.iter().map(|s| s.to_string()).collect();
    for f in &ix.files {
        if f.symbols.iter().any(|s| s.refs.iter().any(|r| crate::parse::ref_base(r).0 == old))
            || f.file_refs.iter().any(|r| crate::parse::ref_base(r).0 == old)
            || f.imports.iter().any(|i| i.names.iter().any(|n| n == old))
        {
            // A file that defines its own `old` (another definition) is left alone.
            if all_defs.contains(f.path.as_str()) && !def_files.contains(f.path.as_str()) {
                continue;
            }
            files.insert(f.path.clone());
        }
    }
    let member = ix.sym(defs[0]).parent.is_some() && ix.sym((defs[0].0, ix.sym(defs[0]).parent.unwrap_or(0))).kind == SymKind::Container;
    let mut changes = Vec::new();
    let mut left_alone = Vec::new();
    let mut count = 0;
    for path in files {
        let lang = Lang::from_path(Path::new(&path)).ok_or_else(|| format!("{path}: unsupported language"))?;
        let before = ws.source.read(&path).ok_or_else(|| format!("cannot read {path}"))?;
        let found = scan(lang, &before, old, new, member).ok_or_else(|| format!("cannot parse {path}"))?;
        left_alone.extend(found.skipped.iter().map(|r| format!("{path}:{}", r + 1)));
        if found.uses.is_empty() {
            continue;
        }
        if let Some(r) = found.shadow {
            return Err(format!(
                "{path}:{}: a local variable or parameter is also called `{old}`; rename it first (nothing changed)",
                r + 1
            ));
        }
        if let Some(r) = found.taken {
            return Err(format!("{path}:{}: `{new}` is already used there and would collide (nothing changed)", r + 1));
        }
        let mut after = String::with_capacity(before.len());
        let mut last = 0;
        for (s, e, shorthand) in &found.uses {
            after.push_str(&before[last..*s]);
            if *shorthand {
                after.push_str(old); // `{ old }` → `{ old: new }` keeps the object's key
                after.push_str(": ");
            }
            after.push_str(new);
            last = *e;
        }
        after.push_str(&before[last..]);
        let eb = lang.parse(&before).map(|t| error_count(t.root_node())).unwrap_or(0);
        let ea = lang.parse(&after).map(|t| error_count(t.root_node())).unwrap_or(u32::MAX);
        if ea > eb {
            return Err(format!("{path}: renaming would introduce syntax errors; nothing changed"));
        }
        count += found.uses.len();
        let diff = similar::TextDiff::from_lines(before.as_ref(), after.as_str())
            .unified_diff()
            .context_radius(1)
            .header(&format!("a/{path}"), &format!("b/{path}"))
            .to_string();
        changes.push(FileChange { path, created: false, after, before: Some(before.to_string()), diff });
    }
    let definitions = defs.iter().map(|id| format!("{}::{}", ix.file(*id).path, ix.sym(*id).qual)).collect();
    Ok(RenamePlan { changes, occurrences: count, definitions, left_alone })
}

/// Split into identifier and non-identifier tokens (whitespace dropped). UTF-8 safe.
fn lex(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if c.is_whitespace() {
            continue;
        }
        if c.is_alphanumeric() || c == '_' {
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = it.peek() {
                if d.is_alphanumeric() || d == '_' {
                    end = j + d.len_utf8();
                    it.next();
                } else {
                    break;
                }
            }
            out.push(&s[i..end]);
        } else {
            out.push(&s[i..i + c.len_utf8()]);
        }
    }
    out
}

/// If `old` → `new` (whole files, keyed by path) is exactly a consistent identifier
/// renaming, return the mapping.
pub fn detect_rename(pairs: &[(String, String, String)]) -> Option<BTreeMap<String, String>> {
    let mut map: HashMap<&str, &str> = HashMap::new();
    let mut back: HashMap<&str, &str> = HashMap::new();
    for (_, old, new) in pairs {
        let (a, b) = (lex(old), lex(new));
        if a.len() != b.len() {
            return None;
        }
        for (x, y) in a.iter().zip(&b) {
            if x == y {
                continue;
            }
            if !is_identifier(x) || !is_identifier(y) {
                return None;
            }
            if *map.entry(x).or_insert(y) != *y || *back.entry(y).or_insert(x) != *x {
                return None;
            }
        }
    }
    if map.is_empty() {
        return None;
    }
    Some(map.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_consistent_renames_only() {
        let p = |o: &str, n: &str| vec![("f".to_string(), o.to_string(), n.to_string())];
        let m = detect_rename(&p("fn a(x) { b(x) }", "fn a(y) { b(y) }")).unwrap();
        assert_eq!(m.get("x").map(String::as_str), Some("y"));
        assert!(detect_rename(&p("a + b", "a - b")).is_none(), "operator change");
        assert!(detect_rename(&p("f(x, x)", "f(y, z)")).is_none(), "inconsistent");
        assert!(detect_rename(&p("same", "same")).is_none(), "no change");
        assert!(detect_rename(&p("f(x)", "f(x, y)")).is_none(), "added code");
        assert!(detect_rename(&p("// é — x\nf(x)", "// é — x\nf(y)")).is_some(), "UTF-8 text");
    }
}
