//! History replay: measure context quality against what real commits needed.
//!
//! For each past commit we rebuild the repository as it was just before it, put the
//! cursor where the change starts, and ask every method for context. Ground truth:
//!
//! * **modified** — definitions the commit changed (outside the target). An editor
//!   needs these in full.
//! * **used** — existing definitions whose names the commit's added lines introduce
//!   and that the target alone does not show.
//!
//! `recall` counts a need as covered when its definition appears in any form;
//! `edit_recall` counts modified definitions shown in full.

use crate::config::Config;
use crate::context::{self, Mode, Request};
use crate::git::{self, History};
use crate::index::{index_one, Index, MemSource, MAX_FILE_BYTES};
use crate::lang::{Lang, SymKind};
use crate::parse::FileIndex;
use crate::workspace::{Workspace, HISTORY_COMMITS};
use anyhow::{bail, Result};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Options {
    pub commits: usize,
    pub budgets: Vec<u32>,
    pub max_files: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options { commits: 40, budgets: vec![1000, 2000, 4000, 8000], max_files: 12 }
    }
}

pub struct Case {
    pub commit: String,
    pub file: String,
    pub line: u32,
    pub target: Option<String>,
    pub modified: Vec<(String, String)>,
    pub used: Vec<String>,
    pub position: usize,
    pub ws: Workspace,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct Score {
    pub method: String,
    pub budget: u32,
    pub recall: f64,
    pub edit_recall: f64,
    pub mean_tokens: f64,
    pub max_tokens: u32,
    pub mean_ms: f64,
    pub needs: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub repo: String,
    pub cases: usize,
    pub needs: usize,
    pub scores: Vec<Score>,
}

struct Hunk {
    old_start: u32,
    old_count: u32,
}

struct FileDiff {
    path: String,
    hunks: Vec<Hunk>,
    added: Vec<String>,
}

fn parse_diff(diff: &str) -> Vec<FileDiff> {
    let mut out: Vec<FileDiff> = Vec::new();
    let mut old_path: Option<String> = None;
    for line in diff.lines() {
        if let Some(p) = line.strip_prefix("--- ") {
            old_path = p.strip_prefix("a/").map(str::to_string);
        } else if let Some(p) = line.strip_prefix("+++ ") {
            let _new = p;
            match old_path.take() {
                Some(op) => out.push(FileDiff { path: op, hunks: Vec::new(), added: Vec::new() }),
                None => out.push(FileDiff { path: String::new(), hunks: Vec::new(), added: Vec::new() }),
            }
        } else if let Some(h) = line.strip_prefix("@@ -") {
            let spec = h.split_whitespace().next().unwrap_or("0");
            let (s, c) = spec.split_once(',').unwrap_or((spec, "1"));
            if let Some(f) = out.last_mut() {
                f.hunks.push(Hunk { old_start: s.parse().unwrap_or(0), old_count: c.parse().unwrap_or(1) });
            }
        } else if let Some(a) = line.strip_prefix('+') {
            if let Some(f) = out.last_mut() {
                f.added.push(a.to_string());
            }
        }
    }
    out.retain(|f| !f.path.is_empty());
    out
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| w.len() > 2 && !w.chars().next().unwrap().is_ascii_digit())
}

/// Parsed-file cache keyed by blob id, shared across snapshots.
#[derive(Default)]
struct BlobCache {
    text: HashMap<String, Arc<str>>,
    index: HashMap<(String, Lang), Option<FileIndex>>,
}

fn snapshot(root: &Path, rev: &str, cache: &mut BlobCache) -> Result<(Index, MemSource)> {
    let entries: Vec<(String, String, Lang)> = git::ls_tree(root, rev)?
        .into_iter()
        .filter(|(_, p)| !is_vendored(p))
        .filter_map(|(oid, p)| Lang::from_path(Path::new(&p)).map(|l| (oid, p, l)))
        .collect();
    let mut missing: Vec<String> =
        entries.iter().filter(|(oid, _, _)| !cache.text.contains_key(oid)).map(|(oid, _, _)| oid.clone()).collect();
    missing.sort();
    missing.dedup();
    if !missing.is_empty() {
        let blobs = git::read_blobs(root, &missing)?;
        for (oid, blob) in missing.into_iter().zip(blobs) {
            let text = blob.filter(|b| (b.len() as u64) <= MAX_FILE_BYTES).and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
            cache.text.insert(oid, Arc::from(text));
        }
    }
    let todo: Vec<&(String, String, Lang)> = entries.iter().filter(|(oid, _, l)| !cache.index.contains_key(&(oid.clone(), *l))).collect();
    let parsed: Vec<((String, Lang), Option<FileIndex>)> = todo
        .par_iter()
        .map(|(oid, path, l)| {
            let text = &cache.text[oid];
            ((oid.clone(), *l), if text.is_empty() { None } else { index_one(path, text) })
        })
        .collect();
    cache.index.extend(parsed);
    let mut files = Vec::new();
    let mut src = MemSource::default();
    for (oid, path, l) in entries {
        if let Some(mut fi) = cache.index.get(&(oid.clone(), l)).cloned().flatten() {
            fi.path = path.clone();
            files.push(fi);
            src.files.insert(path, cache.text[&oid].clone());
        }
    }
    Ok((Index::new(files), src))
}

fn is_vendored(p: &str) -> bool {
    p.split('/').any(|c| matches!(c, "node_modules" | "vendor" | "dist" | "build" | "target" | ".venv" | "venv" | "third_party"))
}

/// Rebuild past states and derive ground truth for up to `opts.commits` commits.
pub fn collect(root: &Path, opts: &Options, config: &Config) -> Result<Vec<Case>> {
    let top: PathBuf = git::toplevel(root).ok_or_else(|| anyhow::anyhow!("{} is not a git repository", root.display()))?;
    let history = Arc::new(History::load(&top, HISTORY_COMMITS));
    if history.commits.is_empty() {
        bail!("no commits found");
    }
    let mut cache = BlobCache::default();
    let mut cases = Vec::new();
    for (pos, (commit, files)) in history.commits.iter().enumerate() {
        if cases.len() >= opts.commits {
            break;
        }
        let code_files: Vec<&String> = files.iter().filter(|f| Lang::from_path(Path::new(f)).is_some() && !is_vendored(f)).collect();
        if code_files.is_empty() || code_files.len() > opts.max_files {
            continue;
        }
        let parent = format!("{commit}^");
        if git::git(&top, &["rev-parse", "--verify", "-q", &parent]).is_err() {
            continue;
        }
        let mut args = vec!["diff", "--no-color", "--no-ext-diff", "--no-renames", "-U0", parent.as_str(), commit.as_str(), "--"];
        args.extend(code_files.iter().map(|s| s.as_str()));
        let Ok(diff) = git::git(&top, &args) else { continue };
        let diffs: Vec<FileDiff> = parse_diff(&diff).into_iter().filter(|d| !d.hunks.is_empty()).collect();
        if diffs.is_empty() {
            continue;
        }
        let (index, src) = snapshot(&top, &parent, &mut cache)?;
        // Target: the modified file with the most changed old lines.
        let Some(target_diff) = diffs
            .iter()
            .filter(|d| index.by_path.contains_key(&d.path))
            .max_by_key(|d| d.hunks.iter().map(|h| h.old_count.max(1)).sum::<u32>())
        else {
            continue;
        };
        let fid = index.by_path[&target_diff.path];
        let tf = &index.files[fid as usize];
        let line = target_diff.hunks[0].old_start.max(1);
        let target = tf.symbol_at(line - 1);
        let target_qual = target.map(|t| tf.symbols[t].qual.clone());
        let (t_lo, t_hi) = target.map(|t| (tf.symbols[t].start_row, tf.symbols[t].end_row)).unwrap_or((u32::MAX, 0));
        let target_ancestors: HashSet<usize> = target.map(|t| tf.ancestors(t).into_iter().collect()).unwrap_or_default();

        let mut modified: Vec<(String, String)> = Vec::new();
        for d in &diffs {
            let Some(&f) = index.by_path.get(&d.path) else { continue };
            let fi = &index.files[f as usize];
            for h in &d.hunks {
                let (a, b) = if h.old_count == 0 {
                    (h.old_start.saturating_sub(1), h.old_start.saturating_sub(1))
                } else {
                    (h.old_start - 1, h.old_start + h.old_count - 2)
                };
                for row in a..=b {
                    let Some(si) = fi.symbol_at(row) else { continue };
                    let s = &fi.symbols[si];
                    if s.kind == SymKind::Container {
                        continue;
                    }
                    if f == fid && (Some(si) == target || (t_lo <= s.start_row && s.end_row <= t_hi) || target_ancestors.contains(&si)) {
                        continue;
                    }
                    modified.push((d.path.clone(), s.qual.clone()));
                }
            }
        }
        modified.sort();
        modified.dedup();

        let target_text: String = match target {
            Some(t) => {
                let s = &tf.symbols[t];
                src.files.get(&tf.path).map(|txt| txt[s.start_byte as usize..s.end_byte as usize].to_string()).unwrap_or_default()
            }
            None => String::new(),
        };
        let visible: HashSet<&str> = words(&target_text).collect();
        let modified_names: HashSet<&str> = modified.iter().map(|(_, q)| q.rsplit('.').next().unwrap_or(q)).collect();
        let mut used: Vec<String> = Vec::new();
        for d in &diffs {
            for l in &d.added {
                for w in words(l) {
                    if visible.contains(w) || modified_names.contains(w) {
                        continue;
                    }
                    if let Some(defs) = index.defs.get(w) {
                        let outside_target = defs.iter().any(|id| !(id.0 == fid && target.map(|t| t as u32 == id.1).unwrap_or(false)));
                        if defs.len() <= config.rank.max_defs && outside_target {
                            used.push(w.to_string());
                        }
                    }
                }
            }
        }
        used.sort();
        used.dedup();
        if modified.is_empty() && used.is_empty() {
            continue;
        }
        let file = target_diff.path.clone();
        let ws = Workspace::from_parts(top.clone(), index, Arc::new(src), config.clone(), history.clone());
        cases.push(Case { commit: commit.clone(), file, line, target: target_qual, modified, used, position: pos + 1, ws });
    }
    Ok(cases)
}

/// What a method showed: (file, qual) → mode, plus visible names.
struct Shown {
    syms: HashMap<(String, String), Mode>,
    names: HashSet<String>,
    tokens: u32,
    ms: f64,
}

fn score_case(case: &Case, shown: &Shown) -> (usize, usize, usize, usize) {
    let mut covered = 0;
    let mut edit_full = 0;
    for m in &case.modified {
        if let Some(mode) = shown.syms.get(m) {
            covered += 1;
            if *mode == Mode::Full {
                edit_full += 1;
            }
        }
    }
    for u in &case.used {
        if shown.names.contains(u) {
            covered += 1;
        }
    }
    (covered, case.modified.len() + case.used.len(), edit_full, case.modified.len())
}

fn run_novast(case: &Case, budget: u32) -> Option<Shown> {
    let mut req = Request::new(case.file.clone(), case.line, budget);
    req.history_from = case.position;
    let t = std::time::Instant::now();
    let ctx = context::build(&case.ws, &req).ok()?;
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let mut syms = HashMap::new();
    let mut names = HashSet::new();
    for i in &ctx.included {
        syms.insert((i.file.clone(), i.symbol.clone()), i.mode);
        names.insert(i.symbol.rsplit('.').next().unwrap_or(&i.symbol).to_string());
    }
    Some(Shown { syms, names, tokens: ctx.tokens, ms })
}

/// Baseline: raw text of the target file, centered on the cursor, until the budget.
fn run_window(case: &Case, budget: u32) -> Option<Shown> {
    let t = std::time::Instant::now();
    let ws = &case.ws;
    let fid = *ws.index.by_path.get(&case.file)?;
    let text = ws.text(fid)?;
    let row = case.line - 1;
    let (mut a, mut b) = (row, row);
    let mut used = text.cost(a, b);
    let last = text.rows().saturating_sub(1);
    loop {
        let mut grew = false;
        if a > 0 && used + text.cost(a - 1, a - 1) <= budget {
            a -= 1;
            used += text.cost(a, a);
            grew = true;
        }
        if b < last && used + text.cost(b + 1, b + 1) <= budget {
            b += 1;
            used += text.cost(b, b);
            grew = true;
        }
        if !grew {
            break;
        }
    }
    let mut syms = HashMap::new();
    let mut names = HashSet::new();
    for s in &ws.index.files[fid as usize].symbols {
        if s.start_row >= a && s.start_row <= b {
            let mode = if s.end_row <= b { Mode::Full } else { Mode::Window };
            syms.insert((case.file.clone(), s.qual.clone()), mode);
            names.insert(s.name.clone());
        }
    }
    Some(Shown { syms, names, tokens: used, ms: t.elapsed().as_secs_f64() * 1000.0 })
}

/// Baseline: skeletons of the target file and its directory siblings until the budget.
fn run_skeleton(case: &Case, budget: u32) -> Option<Shown> {
    let t = std::time::Instant::now();
    let ws = &case.ws;
    let dir = case.file.rsplit_once('/').map(|x| x.0).unwrap_or("");
    let mut order: Vec<&FileIndex> = ws.index.files.iter().filter(|f| f.path.rsplit_once('/').map(|x| x.0).unwrap_or("") == dir).collect();
    order.sort_by_key(|f| (f.path != case.file, f.path.clone()));
    let mut used = 0;
    let mut syms = HashMap::new();
    let mut names = HashSet::new();
    for f in order {
        let sk = context::skeleton(ws, &f.path).ok()?;
        let cost = ws.tok.count(&sk);
        if used + cost > budget {
            continue;
        }
        used += cost;
        for s in &f.symbols {
            let mode = if s.kind == SymKind::Function && s.hide.is_some() { Mode::Signature } else { Mode::Full };
            syms.insert((f.path.clone(), s.qual.clone()), mode);
            names.insert(s.name.clone());
        }
    }
    Some(Shown { syms, names, tokens: used, ms: t.elapsed().as_secs_f64() * 1000.0 })
}

pub fn evaluate(cases: &[Case], budgets: &[u32], methods: &[&str]) -> Vec<Score> {
    let mut scores = Vec::new();
    for &m in methods {
        for &b in budgets {
            let results: Vec<(usize, usize, usize, usize, u32, f64)> = cases
                .par_iter()
                .filter_map(|c| {
                    let shown = match m {
                        "novast" => run_novast(c, b),
                        "window" => run_window(c, b),
                        "skeleton" => run_skeleton(c, b),
                        _ => None,
                    }?;
                    let (cov, need, ef, en) = score_case(c, &shown);
                    Some((cov, need, ef, en, shown.tokens, shown.ms))
                })
                .collect();
            let n = results.len().max(1) as f64;
            let cov: usize = results.iter().map(|r| r.0).sum();
            let need: usize = results.iter().map(|r| r.1).sum();
            let ef: usize = results.iter().map(|r| r.2).sum();
            let en: usize = results.iter().map(|r| r.3).sum();
            scores.push(Score {
                method: m.to_string(),
                budget: b,
                recall: if need > 0 { cov as f64 / need as f64 } else { 0.0 },
                edit_recall: if en > 0 { ef as f64 / en as f64 } else { 0.0 },
                mean_tokens: results.iter().map(|r| r.4 as f64).sum::<f64>() / n,
                max_tokens: results.iter().map(|r| r.4).max().unwrap_or(0),
                mean_ms: results.iter().map(|r| r.5).sum::<f64>() / n,
                needs: need,
            });
        }
    }
    scores
}

pub fn run(root: &Path, opts: &Options, config: &Config) -> Result<Report> {
    let cases = collect(root, opts, config)?;
    if cases.is_empty() {
        bail!("no usable commits: need commits that modify existing source files in a supported language");
    }
    let scores = evaluate(&cases, &opts.budgets, &["novast", "skeleton", "window"]);
    Ok(Report {
        repo: root.display().to_string(),
        cases: cases.len(),
        needs: cases.iter().map(|c| c.modified.len() + c.used.len()).sum(),
        scores,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct TuneResult {
    pub budget: u32,
    pub train_cases: usize,
    pub holdout_cases: usize,
    /// Objective (recall + 0.25 × edit-recall) with the starting weights.
    pub train_before: f64,
    pub train_after: f64,
    pub holdout_before: f64,
    pub holdout_after: f64,
    pub config: Config,
    pub trials: usize,
}

fn objective(cases: &[&Case], budget: u32) -> f64 {
    let (mut cov, mut need, mut ef, mut en) = (0usize, 0usize, 0usize, 0usize);
    let r: Vec<(usize, usize, usize, usize)> = cases.par_iter().filter_map(|c| run_novast(c, budget).map(|s| score_case(c, &s))).collect();
    for x in r {
        cov += x.0;
        need += x.1;
        ef += x.2;
        en += x.3;
    }
    let recall = if need > 0 { cov as f64 / need as f64 } else { 0.0 };
    let edit = if en > 0 { ef as f64 / en as f64 } else { 0.0 };
    recall + 0.25 * edit
}

fn set(cases: &mut [Case], cfg: &Config) {
    for c in cases.iter_mut() {
        c.ws.config = cfg.clone();
    }
}

/// Coordinate descent over ranking/packing weights on alternate commits, scored on
/// the held-out rest so the reported gain is not measured on the data it was fit to.
pub fn tune(cases: &mut [Case], base: &Config, budget: u32) -> TuneResult {
    type Knob = (&'static str, &'static [f64], fn(&mut Config, f64));
    let knobs: [Knob; 6] = [
        ("cochange_share", &[0.0, 0.1, 0.2, 0.35], |c, v| c.rank.cochange_share = v),
        ("reverse", &[0.1, 0.25, 0.5, 1.0], |c, v| c.rank.reverse = v),
        ("file_share", &[0.05, 0.15, 0.3, 0.45], |c, v| c.rank.file_share = v),
        ("teleport", &[0.15, 0.3, 0.5], |c, v| c.rank.teleport = v),
        ("sig_value", &[0.4, 0.55, 0.7, 0.85], |c, v| c.pack.sig_value = v),
        ("proximity", &[0.0, 0.5, 1.5, 3.0], |c, v| c.pack.proximity = v),
    ];
    let score = |cases: &mut [Case], cfg: &Config, train: bool| -> f64 {
        set(cases, cfg);
        let pick: Vec<&Case> = cases.iter().enumerate().filter(|(i, _)| (i % 2 == 0) == train).map(|(_, c)| c).collect();
        objective(&pick, budget)
    };
    let train_before = score(cases, base, true);
    let holdout_before = score(cases, base, false);
    let mut best = (train_before, base.clone());
    let mut trials = 0;
    for _pass in 0..2 {
        let mut improved = false;
        for (_name, values, apply) in &knobs {
            for &v in values.iter() {
                let mut cfg = best.1.clone();
                apply(&mut cfg, v);
                if cfg.rank.file_share + cfg.rank.cochange_share > 0.85 || cfg == best.1 {
                    continue;
                }
                let s = score(cases, &cfg, true);
                trials += 1;
                if s > best.0 + 1e-9 {
                    best = (s, cfg);
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }
    let holdout_after = score(cases, &best.1, false);
    set(cases, &best.1);
    TuneResult {
        budget,
        train_cases: cases.len().div_ceil(2),
        holdout_cases: cases.len() / 2,
        train_before,
        train_after: best.0,
        holdout_before,
        holdout_after,
        config: best.1,
        trials,
    }
}
