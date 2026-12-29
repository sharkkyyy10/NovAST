//! Zero-token edits: changes that are pure mechanics and need no model at all.
//!
//! `rename` rewrites every identifier node spelled `old` (never text inside strings or
//! comments) in the files that define or reference it, re-parses each file, and refuses
//! the batch if any file gains a syntax error. `detect_rename` recognizes a past change
//! that was exactly such a rename, so history can say how much work needed 0 tokens.

use crate::lang::Lang;
use crate::parse::error_count;
use crate::weave::FileChange;
use crate::workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

pub fn is_identifier(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_alphabetic() || f == '_') && c.all(|x| x.is_alphanumeric() || x == '_')
}

/// Byte ranges of identifier leaves spelled `name`.
fn occurrences(lang: Lang, code: &str, name: &str) -> Option<Vec<(usize, usize)>> {
    let tree = lang.parse(code)?;
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if n.child_count() == 0 {
            let k = n.kind();
            let ident_like = k.ends_with("identifier") || k == "constant" || k == "name" || k == "field_name";
            if ident_like && &code[n.byte_range()] == name {
                out.push((n.start_byte(), n.end_byte()));
            }
            continue;
        }
        if n.kind().contains("comment") || n.kind().contains("string") {
            continue;
        }
        let mut c = n.walk();
        for ch in n.children(&mut c) {
            stack.push(ch);
        }
    }
    out.sort_unstable();
    Some(out)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RenamePlan {
    pub changes: Vec<FileChange>,
    pub occurrences: usize,
    /// Definitions spelled `old` that were renamed (file::qual).
    pub definitions: Vec<String>,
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
    let mut changes = Vec::new();
    let mut count = 0;
    for path in files {
        let lang = Lang::from_path(Path::new(&path)).ok_or_else(|| format!("{path}: unsupported language"))?;
        let before = ws.source.read(&path).ok_or_else(|| format!("cannot read {path}"))?;
        let occ = occurrences(lang, &before, old).ok_or_else(|| format!("cannot parse {path}"))?;
        if occ.is_empty() {
            continue;
        }
        let mut after = String::with_capacity(before.len());
        let mut last = 0;
        for (s, e) in &occ {
            after.push_str(&before[last..*s]);
            after.push_str(new);
            last = *e;
        }
        after.push_str(&before[last..]);
        let eb = lang.parse(&before).map(|t| error_count(t.root_node())).unwrap_or(0);
        let ea = lang.parse(&after).map(|t| error_count(t.root_node())).unwrap_or(u32::MAX);
        if ea > eb {
            return Err(format!("{path}: renaming would introduce syntax errors; nothing changed"));
        }
        count += occ.len();
        let diff = similar::TextDiff::from_lines(before.as_ref(), after.as_str())
            .unified_diff()
            .context_radius(1)
            .header(&format!("a/{path}"), &format!("b/{path}"))
            .to_string();
        changes.push(FileChange { path, created: false, after, diff });
    }
    let definitions = defs.iter().map(|id| format!("{}::{}", ix.file(*id).path, ix.sym(*id).qual)).collect();
    Ok(RenamePlan { changes, occurrences: count, definitions })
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
