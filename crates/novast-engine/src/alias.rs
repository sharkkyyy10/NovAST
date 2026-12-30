//! Lossless identifier aliasing ("equational" encoding).
//!
//! Long identifiers that repeat are replaced by single-token symbols that never occur in
//! the source (`α`, `β`, …), declared once in a legend line: `## aliases: α=generateHeatmap`.
//! Each alias is kept only if a recount with the real tokenizer proves it saves tokens.
//! `expand` reverses the mapping exactly, so model output written with aliases is
//! turned back into real code before it is applied.

use crate::tokens::Tokenizer;
use std::collections::HashMap;

/// Candidate alias symbols. Only those that are one token alone and after a space, and
/// absent from the text, are used.
const POOL: &str = "αβγδεζηθικλμνξπρστυφχψωΓΔΘΛΞΠΣΦΨΩ";

pub const LEGEND: &str = "## aliases: ";

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}
fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Occurrences of whole identifiers.
fn identifiers(text: &str) -> HashMap<&str, usize> {
    let mut out: HashMap<&str, usize> = HashMap::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if is_ident_start(c) && (i == 0 || !is_ident(b[i - 1] as char)) {
            let start = i;
            while i < b.len() && is_ident(b[i] as char) {
                i += 1;
            }
            *out.entry(&text[start..i]).or_default() += 1;
        } else {
            i += 1;
        }
    }
    out
}

/// Replace whole-identifier occurrences of `name` with `with`.
fn replace_ident(text: &str, name: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let b = text.as_bytes();
    let mut last = 0;
    let mut from = 0;
    while let Some(pos) = text[from..].find(name) {
        let s = from + pos;
        let e = s + name.len();
        let before_ok = s == 0 || !is_ident(b[s - 1] as char);
        let after_ok = e >= b.len() || !is_ident(b[e] as char);
        if before_ok && after_ok {
            out.push_str(&text[last..s]);
            out.push_str(with);
            last = e;
        }
        from = e;
    }
    out.push_str(&text[last..]);
    out
}

fn legend(aliases: &[(String, String)]) -> String {
    if aliases.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = aliases.iter().map(|(a, n)| format!("{a}={n}")).collect();
    format!("{LEGEND}{}\n", parts.join(" "))
}

#[derive(Clone, Debug, Default)]
pub struct Encoded {
    /// Legend line (or empty) followed by the aliased text.
    pub text: String,
    /// (alias, name) pairs used in this text.
    pub aliases: Vec<(String, String)>,
    pub tokens_before: u32,
    pub tokens_after: u32,
}

/// Alias identifiers in `text`. `fixed` aliases (from earlier in a session) are reused
/// for the same names so a conversation sees one consistent mapping. Symbols occurring in
/// `reserved` (the request) are never used: asked to print `α`, the model must be able to.
pub fn encode(text: &str, tok: &Tokenizer, fixed: &[(String, String)], reserved: &str) -> Encoded {
    let before = tok.count(text);
    let counts = identifiers(text);
    let taken: Vec<&str> = fixed.iter().map(|(a, _)| a.as_str()).collect();
    let mut free: Vec<String> = POOL
        .chars()
        .map(|c| c.to_string())
        .filter(|c| !text.contains(c.as_str()) && !reserved.contains(c.as_str()) && !taken.contains(&c.as_str()))
        .filter(|c| tok.count(c) == 1 && tok.count(&format!(" {c}")) == 1)
        .collect();
    free.reverse(); // pop() hands out α first

    // Candidates by estimated saving: occurrences × (tokens of name − 1) − legend entry.
    let mut cands: Vec<(&str, i64)> = counts
        .iter()
        .filter(|(n, c)| n.len() >= 5 && **c >= 2)
        .map(|(n, c)| {
            let t = tok.count(&format!(" {n}")) as i64;
            (*n, *c as i64 * (t - 1) - (t + 2))
        })
        .filter(|(_, s)| *s > 0)
        .collect();
    cands.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));

    let mut cur = text.to_string();
    let mut used: Vec<(String, String)> = Vec::new();
    let mut best = before;
    let fixed_map: HashMap<&str, &str> = fixed
        .iter()
        .filter(|(a, _)| !text.contains(a.as_str()) && !reserved.contains(a.as_str()))
        .map(|(a, n)| (n.as_str(), a.as_str()))
        .collect();
    for (name, _) in cands.into_iter().take(60) {
        let alias = match fixed_map.get(name) {
            Some(a) => a.to_string(),
            None => match free.last() {
                Some(a) => a.clone(),
                None => continue,
            },
        };
        let trial = replace_ident(&cur, name, &alias);
        let mut trial_used = used.clone();
        trial_used.push((alias.clone(), name.to_string()));
        let total = tok.count(&trial) + tok.count(&legend(&trial_used));
        if total < best {
            best = total;
            cur = trial;
            if !fixed_map.contains_key(name) {
                free.pop();
            }
            used = trial_used;
        }
    }
    used.sort();
    let encoded = format!("{}{}", legend(&used), cur);
    let after = tok.count(&encoded);
    if used.is_empty() || after >= before {
        return Encoded { text: text.to_string(), aliases: Vec::new(), tokens_before: before, tokens_after: before };
    }
    Encoded { text: encoded, aliases: used, tokens_before: before, tokens_after: after }
}

/// Turn aliased text (model output) back into real identifiers.
pub fn expand(text: &str, aliases: &[(String, String)]) -> String {
    let mut out = text.to_string();
    for (a, n) in aliases {
        if out.contains(a.as_str()) {
            out = out.replace(a.as_str(), n);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TokenizerKind;

    fn tok() -> Tokenizer {
        Tokenizer(TokenizerKind::O200k)
    }

    #[test]
    fn round_trip_is_exact_and_saves_tokens() {
        let one = "fn generate_heatmap_rows(rows: &[RowDescriptor]) -> Vec<RowDescriptor> {\n    let filtered = rows.iter().filter(|r| r.is_visible_descriptor()).cloned();\n    filtered.map(|r| RowDescriptor::normalize_descriptor(r)).collect::<Vec<RowDescriptor>>()\n}\nfn other(a: RowDescriptor, b: RowDescriptor) -> RowDescriptor { generate_heatmap_rows(&[a, b]).remove(0) }\n";
        let src = &one.repeat(4);
        let e = encode(src, &tok(), &[], "");
        assert!(!e.aliases.is_empty());
        assert!(e.tokens_after < e.tokens_before, "{} !< {}", e.tokens_after, e.tokens_before);
        let body = e.text.split_once('\n').unwrap().1;
        assert_eq!(&expand(body, &e.aliases), src);
    }

    #[test]
    fn short_or_rare_names_are_left_alone() {
        let src = "let a = sym(id);\nlet b = sym(id);\n";
        let e = encode(src, &tok(), &[], "");
        assert!(e.aliases.is_empty());
        assert_eq!(e.text, src);
    }

    #[test]
    fn never_uses_a_symbol_from_the_request_or_the_source() {
        let src = &"let x: RowDescriptor = RowDescriptor::new_descriptor(); // β\n".repeat(12);
        let fixed = vec![("γ".to_string(), "RowDescriptor".to_string())];
        let e = encode(src, &tok(), &fixed, "print α and γ");
        assert!(!e.aliases.is_empty() && e.aliases.iter().all(|(a, _)| !"αβγ".contains(a.as_str())), "{:?}", e.aliases);
    }

    #[test]
    fn whole_identifiers_only() {
        assert_eq!(replace_ident("foo foobar barfoo foo_x foo.", "foo", "α"), "α foobar barfoo foo_x α.");
    }

    #[test]
    fn session_aliases_are_reused() {
        let src = &"let x: RowDescriptor = RowDescriptor::new_descriptor();\n".repeat(12);
        let fixed = vec![("ω".to_string(), "RowDescriptor".to_string())];
        let e = encode(src, &tok(), &fixed, "");
        assert!(e.aliases.contains(&fixed[0]), "{:?}", e.aliases);
        assert!(e.aliases.iter().all(|(a, n)| a != "ω" || n == "RowDescriptor"));
    }
}
