//! What the task text says about where the work is.
//!
//! Two independent signals, neither of which calls a model:
//! * **words**: the request's words against the subwords of names, paths and references
//!   (`parse_http_url` and `parseHttpURL` both contain parse, http, url);
//! * **memory**: past commits whose subject resembles the request, and the files those
//!   commits changed. The repository's history acts as an index from intent to code.

use crate::git::History;
use crate::index::{Index, SymId};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Words that say nothing about location in a commit subject or request.
const STOP: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "if", "in", "into", "is", "it", "its", "make",
    "not", "of", "on", "or", "our", "should", "so", "some", "that", "the", "their", "them", "then", "this", "to", "too", "up", "use",
    "using", "was", "we", "when", "which", "will", "with", "you", "your", "add", "added", "adds", "fix", "fixed", "fixes", "update",
    "updated", "updates", "change", "changed", "changes", "remove", "removed", "improve", "improved", "feat", "chore", "refactor",
    "support", "more", "new",
];

fn stem(w: &str) -> String {
    for suf in ["ing", "ed", "es", "s"] {
        if let Some(b) = w.strip_suffix(suf) {
            if b.len() >= 4 && !b.ends_with('s') {
                return b.to_string();
            }
        }
    }
    w.to_string()
}

/// Call `f` with each lowercase subword of `s`, splitting on punctuation and camelCase.
fn subwords(s: &str, mut f: impl FnMut(&str)) {
    let mut cur = String::new();
    let mut prev_lower = false;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                f(&cur);
                cur.clear();
            }
            prev_lower = false;
            continue;
        }
        let next_lower = it.peek().map(|n| n.is_lowercase()).unwrap_or(false);
        if c.is_uppercase() && !cur.is_empty() && (prev_lower || next_lower) {
            f(&cur);
            cur.clear();
        }
        prev_lower = c.is_lowercase() || c.is_numeric();
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        f(&cur);
    }
}

/// Distinct meaningful words of a request, stemmed.
pub fn keywords(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    subwords(text, |w| {
        if w.chars().count() >= 2 && !STOP.contains(&w) && !w.chars().all(char::is_numeric) {
            out.insert(stem(w));
        }
    });
    out
}

/// Longest request considered: plenty for intent, and bounds the cost of pasted logs.
const MAX_WORDS: usize = 64;

/// Score definitions by the request's words. Values are in `(0, 1]`, best first.
pub fn by_words(ix: &Index, task: &str, limit: usize) -> Vec<(SymId, f64)> {
    let words: Vec<String> = keywords(task).into_iter().take(MAX_WORDS).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let at: HashMap<&str, usize> = words.iter().enumerate().map(|(i, w)| (w.as_str(), i)).collect();
    // Identifiers quoted verbatim in the request are the strongest possible hint.
    let verbatim: HashSet<&str> = task
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| w.len() > 3 && (w.contains('_') || w.chars().skip(1).any(char::is_uppercase)))
        .collect();
    let mask = |s: &str| -> u64 {
        let mut m = 0;
        subwords(s, |w| {
            if let Some(i) = at.get(w).or_else(|| at.get(stem(w).as_str())) {
                m |= 1u64 << i;
            }
        });
        m
    };
    #[derive(Default, Clone, Copy)]
    struct Hit {
        name: u64,
        path: u64,
        refs: u64,
        exact: bool,
    }
    // Split each distinct name once, then fan out to the definitions that carry or use it.
    let matching = |m: &HashMap<String, Vec<SymId>>| -> Vec<(u64, bool, Vec<SymId>)> {
        m.par_iter()
            .filter_map(|(n, ids)| {
                let (k, e) = (mask(n), verbatim.contains(n.as_str()));
                (k != 0 || e).then(|| (k, e, ids.clone()))
            })
            .collect()
    };
    let mut hits: HashMap<SymId, Hit> = HashMap::new();
    for (k, e, ids) in matching(&ix.defs) {
        for id in ids {
            let h = hits.entry(id).or_default();
            h.name |= k;
            h.exact |= e;
        }
    }
    // A member also answers to its container's name.
    let containers: HashMap<SymId, u64> = hits.iter().filter(|(_, h)| h.name != 0).map(|(id, h)| (*id, h.name)).collect();
    for (fi, f) in ix.files.iter().enumerate() {
        let path = mask(&f.path);
        for (si, s) in f.symbols.iter().enumerate() {
            let outer = s.parent.and_then(|p| containers.get(&(fi as u32, p))).copied().unwrap_or(0);
            if path | outer != 0 {
                let h = hits.entry((fi as u32, si as u32)).or_default();
                h.path = path;
                h.name |= outer;
            }
        }
    }
    for (k, _, ids) in matching(&ix.referrers).into_iter().chain(matching(&ix.member_referrers)) {
        for id in ids {
            hits.entry(id).or_default().refs |= k;
        }
    }
    let n = ix.symbol_count().max(1) as f64;
    let idf: Vec<f64> = (0..words.len())
        .map(|i| {
            let df = hits.values().filter(|h| (h.name | h.path | h.refs) >> i & 1 == 1).count() as f64;
            ((n + 1.0) / (df + 1.0)).ln()
        })
        .collect();
    let sum = |m: u64| -> f64 { idf.iter().enumerate().filter(|(i, _)| m >> i & 1 == 1).map(|(_, w)| w).sum() };
    let total: f64 = idf.iter().sum::<f64>().max(1e-9);
    let mut out: Vec<(SymId, f64)> = hits
        .iter()
        .map(|(&id, h)| {
            // Names say what code is; paths and references say what it is near.
            let s = sum(h.name) + 0.5 * sum(h.path & !h.name) + 0.3 * sum(h.refs & !h.name & !h.path) + if h.exact { total } else { 0.0 };
            (id, s)
        })
        .collect();
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    out.truncate(limit);
    let top = out.first().map(|x| x.1).unwrap_or(1.0).max(1e-9);
    out.iter_mut().for_each(|x| x.1 /= top);
    out
}

/// Files changed by past commits with a similar subject, weighted by similarity.
/// Only commits at positions `>= from` are consulted. Ordered, because callers sum it.
pub fn by_memory(history: &History, task: &str, from: usize) -> BTreeMap<String, f64> {
    let q = keywords(task);
    if q.is_empty() {
        return BTreeMap::new();
    }
    let docs = history.keywords();
    let docs = docs.get(from..).unwrap_or(&[]);
    let n = docs.len().max(1) as f64;
    let mut df: HashMap<&str, f64> = HashMap::new();
    for w in docs.iter().flatten() {
        *df.entry(w.as_str()).or_default() += 1.0;
    }
    let idf = |w: &str| df.get(w).map(|d| (1.0 + n / d).ln()).unwrap_or(0.0);
    let norm = |ws: &BTreeSet<String>| ws.iter().map(|w| idf(w)).sum::<f64>();
    // Request words history has never seen say nothing about similarity, so they cost
    // nothing: real requests are wordier than commit subjects.
    let qn = norm(&q);
    if qn <= 0.0 {
        return BTreeMap::new();
    }
    let mut near: Vec<(f64, usize)> = docs
        .iter()
        .enumerate()
        .filter_map(|(i, d)| {
            let shared: f64 = d.iter().filter(|w| q.contains(*w)).map(|w| idf(w)).sum();
            let s = if shared > 0.0 { shared / (qn * norm(d)).sqrt() } else { 0.0 };
            (s >= 0.2).then_some((s, i))
        })
        .collect();
    near.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    let mut out: BTreeMap<String, f64> = BTreeMap::new();
    for (s, i) in near.into_iter().take(15) {
        let files = &history.commits[from + i].1;
        if files.len() > crate::git::MAX_FILES_PER_COMMIT {
            continue;
        }
        for f in files {
            *out.entry(f.clone()).or_default() += s / (files.len() as f64).sqrt();
        }
    }
    out
}

/// A file where the work described by a task probably is.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Place {
    pub file: String,
    pub score: f64,
    /// Definitions in it that match the task's words, best first (with 1-based lines).
    pub symbols: Vec<(String, u32)>,
    /// How much of the score came from similar past commits.
    pub from_history: f64,
}

/// Where to start: files ranked by the task's words and by what similar past commits
/// changed. `memory` weighs the second against the first.
pub fn locate(ix: &Index, history: &History, task: &str, from: usize, memory: f64, words: f64) -> Vec<Place> {
    let mut by_file: HashMap<u32, Vec<(SymId, f64)>> = HashMap::new();
    for (id, s) in by_words(ix, task, 2000) {
        by_file.entry(id.0).or_default().push((id, s)); // already best first
    }
    // The best match decides; further matches in the same file add a little.
    let file_words = |v: &[(SymId, f64)]| v[0].1 + 0.1 * v.iter().skip(1).take(4).map(|x| x.1).sum::<f64>();
    let top_w = by_file.values().map(|v| file_words(v)).fold(0.0, f64::max).max(1e-9);
    let mem = by_memory(history, task, from);
    let top_m = mem.values().cloned().fold(0.0, f64::max).max(1e-9);
    let mut places: HashMap<&str, Place> = HashMap::new();
    for (f, v) in &by_file {
        let path = ix.files[*f as usize].path.as_str();
        let symbols = v.iter().take(3).map(|(id, _)| (ix.sym(*id).qual.clone(), ix.sym(*id).start_row + 1)).collect();
        places.insert(path, Place { file: path.to_string(), score: words * file_words(v) / top_w, symbols, from_history: 0.0 });
    }
    for (path, m) in &mem {
        // Only files that still exist in the index can be a place to start.
        if !ix.by_path.contains_key(path) {
            continue;
        }
        let part = memory * m / top_m;
        let p = places.entry(path).or_insert_with(|| Place { file: path.clone(), score: 0.0, symbols: Vec::new(), from_history: 0.0 });
        p.score += part;
        p.from_history = part / p.score.max(1e-9);
    }
    let mut out: Vec<Place> = places.into_values().filter(|p| p.score > 0.0).collect();
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(a.file.cmp(&b.file)));
    out
}

/// A file that usually changes with the given ones but is absent from the change.
#[derive(Clone, Debug, serde::Serialize, PartialEq)]
pub struct Missing {
    pub file: String,
    /// Lower bound (90%, one-sided) on how often a commit touching `because` also touches
    /// this file: 4 of 4 commits is weaker evidence than 40 of 40.
    pub confidence: f64,
    /// Past commits that touched both.
    pub together: usize,
    pub because: String,
}

/// Wilson score lower bound for `k` successes in `n` trials, z = 1.28.
fn lower_bound(k: f64, n: f64) -> f64 {
    let z2 = 1.28f64 * 1.28;
    let p = k / n;
    ((p + z2 / (2.0 * n) - (z2 * (p * (1.0 - p) / n + z2 / (4.0 * n * n))).sqrt()) / (1.0 + z2 / n)).max(0.0)
}

/// Files that history says belong to a change touching `touched`, most likely first.
/// `exists` filters out files that are gone.
pub fn missing(history: &History, touched: &[String], from: usize, exists: impl Fn(&str) -> bool) -> Vec<Missing> {
    let set: HashSet<&str> = touched.iter().map(String::as_str).collect();
    let mut n: HashMap<&str, usize> = HashMap::new();
    let mut both: HashMap<(&str, &str), usize> = HashMap::new();
    for (_, files) in history.commits.iter().skip(from) {
        if files.len() > crate::git::MAX_FILES_PER_COMMIT {
            continue;
        }
        for t in files.iter().filter(|f| set.contains(f.as_str())) {
            *n.entry(t).or_default() += 1;
            for f in files.iter().filter(|f| !set.contains(f.as_str())) {
                *both.entry((t, f)).or_default() += 1;
            }
        }
    }
    let mut best: HashMap<&str, Missing> = HashMap::new();
    for ((t, f), k) in both {
        let confidence = lower_bound(k as f64, n[t] as f64);
        if k < 2 || !exists(f) {
            continue;
        }
        let better = best.get(f).map(|m| (confidence, t) > (m.confidence, m.because.as_str())).unwrap_or(true);
        if better {
            best.insert(f, Missing { file: f.to_string(), confidence, together: k, because: t.to_string() });
        }
    }
    let mut out: Vec<Missing> = best.into_values().collect();
    out.sort_by(|a, b| b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal).then(a.file.cmp(&b.file)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        let mut v = Vec::new();
        subwords(s, |w| v.push(w.to_string()));
        v
    }

    #[test]
    fn splits_identifiers_of_every_style() {
        assert_eq!(words("parseHttpURL"), ["parse", "http", "url"]);
        assert_eq!(words("parse_http_url"), ["parse", "http", "url"]);
        assert_eq!(words("HTTPServer2.run"), ["http", "server2", "run"]);
        assert_eq!(words("déjàVu — ok"), ["déjà", "vu", "ok"]);
        assert!(keywords("Fix the 42 of it").is_empty());
    }

    fn hist(c: &[(&str, &[&str])]) -> History {
        History::from_parts(c.iter().map(|(s, f)| (s.to_string(), f.iter().map(|x| x.to_string()).collect())).collect())
    }

    #[test]
    fn memory_uses_similar_and_only_older_commits() {
        let h = hist(&[
            ("retry login on timeout", &["future.ts"]),
            ("handle login timeout", &["auth.ts"]),
            ("tweak css colors", &["style.css"]),
        ]);
        let m = by_memory(&h, "login fails after a timeout", 1);
        assert!(m.contains_key("auth.ts") && !m.contains_key("future.ts") && !m.contains_key("style.css"), "{m:?}");
        assert!(by_memory(&h, "login", 99).is_empty());
    }

    #[test]
    fn missing_finds_the_usual_companion() {
        let c: &[&str] = &["schema.sql", "model.py"];
        let h = hist(&[("a", c), ("b", c), ("c", c), ("d", c), ("e", &["other.py"])]);
        let m = missing(&h, &["schema.sql".into()], 0, |_| true);
        assert_eq!((m.len(), m[0].file.as_str(), m[0].together), (1, "model.py", 4));
        assert!(missing(&h, &["schema.sql".into(), "model.py".into()], 0, |_| true).is_empty());
        assert!(missing(&h, &["schema.sql".into()], 0, |_| false).is_empty());
    }
}
