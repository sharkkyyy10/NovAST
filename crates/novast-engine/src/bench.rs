//! History replay: measure context quality against what real commits needed.
//!
//! For each past commit we rebuild the repository as it was just before it, put the
//! cursor where the change starts, and ask every method for context. Ground truth:
//!
//! * **modified** — definitions the commit changed (outside the target). An editor
//!   needs these in full.
//! * **used** — existing definitions the commit's added lines start to use, resolved from
//!   the syntax (see `resolve`). A name that cannot be tied to a definition is not
//!   counted: sharing the spelling of `url` or `get` is not a need.
//!
//! `recall` counts a need as covered when that very definition appears in any form;
//! `edit_recall` counts modified definitions shown in full.

use crate::config::Config;
use crate::context::{self, Mode, Request};
use crate::git::{self, History};
use crate::index::{index_one, Index, MemSource, MAX_FILE_BYTES};
use crate::lang::{Lang, SymKind};
use crate::model::{self, Model, Sample};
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

/// One use of an existing definition. Any of `any` (`(file, qual)`) satisfies it: usually
/// one, more when the same function is written once per platform.
#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Use {
    pub any: Vec<(String, String)>,
}

pub struct Case {
    pub commit: String,
    pub file: String,
    pub line: u32,
    /// Start line of every hunk in the target file (an agent's sequence of visits).
    pub visits: Vec<u32>,
    pub target: Option<String>,
    pub modified: Vec<(String, String)>,
    pub used: Vec<Use>,
    /// New names that some definition has but that could not be resolved, so not counted.
    pub unresolved: Vec<String>,
    pub position: usize,
    /// The commit's subject line: the request, as its author summed it up.
    pub subject: String,
    /// Another commit's subject, as a control.
    pub decoy: String,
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
    /// Mean coverage the model predicted; compare with `recall` to check calibration.
    pub mean_coverage: Option<f64>,
    pub needs: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub repo: String,
    pub cases: usize,
    pub needs: usize,
    /// Of `needs`, definitions newly used rather than modified.
    pub used: usize,
    /// New names left out because the syntax does not say which definition they mean.
    pub unresolved: usize,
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
    /// Rows of the new text that were added, 0-based inclusive.
    new_rows: Vec<(u32, u32)>,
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
                Some(op) => out.push(FileDiff { path: op, hunks: Vec::new(), added: Vec::new(), new_rows: Vec::new() }),
                None => out.push(FileDiff { path: String::new(), hunks: Vec::new(), added: Vec::new(), new_rows: Vec::new() }),
            }
        } else if let Some(h) = line.strip_prefix("@@ -") {
            let mut it = h.split_whitespace();
            let mut range = |sign: &str| -> (u32, u32) {
                let spec = it.next().unwrap_or("0").trim_start_matches(sign);
                let (s, c) = spec.split_once(',').unwrap_or((spec, "1"));
                (s.parse().unwrap_or(0), c.parse().unwrap_or(1))
            };
            let (old, new) = (range("-"), range("+"));
            if let Some(f) = out.last_mut() {
                f.hunks.push(Hunk { old_start: old.0, old_count: old.1 });
                if new.1 > 0 && new.0 > 0 {
                    f.new_rows.push((new.0 - 1, new.0 + new.1 - 2));
                }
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
        let mut used: Vec<Use> = Vec::new();
        let mut unresolved: HashSet<String> = HashSet::new();
        for d in &diffs {
            let introduced: HashSet<&str> = d.added.iter().flat_map(|l| words(l)).filter(|w| !visible.contains(w)).collect();
            if introduced.is_empty() || d.new_rows.is_empty() {
                continue;
            }
            let Ok(after) = git::git(&top, &["show", &format!("{commit}:{}", d.path)]) else { continue };
            let u = crate::resolve::uses(&index, &d.path, &after, &d.new_rows);
            unresolved.extend(u.unresolved.into_iter().filter(|n| introduced.contains(n.as_str())));
            for ids in u.found {
                if !introduced.contains(index.sym(ids[0]).name.as_str()) {
                    continue;
                }
                let is_target = |id: &crate::index::SymId| {
                    id.0 == fid && target.map(|t| t == id.1 as usize || target_ancestors.contains(&(id.1 as usize))).unwrap_or(false)
                };
                if ids.iter().any(is_target) {
                    continue;
                }
                let any: Vec<(String, String)> = ids.iter().map(|id| (index.file(*id).path.clone(), index.sym(*id).qual.clone())).collect();
                if !any.iter().any(|k| modified.contains(k)) {
                    used.push(Use { any });
                }
            }
        }
        used.sort();
        used.dedup();
        if modified.is_empty() && used.is_empty() {
            continue;
        }
        let file = target_diff.path.clone();
        let mut visits: Vec<u32> = target_diff.hunks.iter().map(|h| h.old_start.max(1)).collect();
        visits.dedup();
        visits.truncate(5);
        let ws = Workspace::from_parts(top.clone(), index, Arc::new(src), config.clone(), history.clone());
        cases.push(Case {
            commit: commit.clone(),
            file,
            line,
            visits,
            target: target_qual,
            modified,
            used,
            unresolved: {
                let mut v: Vec<String> = unresolved.into_iter().collect();
                v.sort();
                v
            },
            position: pos + 1,
            subject: history.subjects[pos].clone(),
            decoy: String::new(),
            ws,
        });
    }
    let subjects: Vec<String> = cases.iter().map(|c| c.subject.clone()).collect();
    let n = subjects.len();
    for (i, c) in cases.iter_mut().enumerate() {
        c.decoy = subjects[(i + n / 2) % n].clone();
    }
    Ok(cases)
}

/// What a method showed: (file, qual) → mode.
struct Shown {
    syms: HashMap<(String, String), Mode>,
    tokens: u32,
    ms: f64,
    coverage: Option<f64>,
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
        if u.any.iter().any(|k| shown.syms.contains_key(k)) {
            covered += 1;
        }
    }
    (covered, case.modified.len() + case.used.len(), edit_full, case.modified.len())
}

fn run_novast(case: &Case, budget: u32, learned: Option<bool>) -> Option<Shown> {
    run_task(case, budget, learned, None)
}

fn run_task(case: &Case, budget: u32, learned: Option<bool>, task: Option<&str>) -> Option<Shown> {
    let mut req = Request::new(case.file.clone(), case.line, budget);
    req.history_from = case.position;
    req.learned_values = learned;
    req.task = task.map(str::to_string);
    let t = std::time::Instant::now();
    let ctx = context::build(&case.ws, &req).ok()?;
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let mut syms = HashMap::new();
    for i in &ctx.included {
        syms.insert((i.file.clone(), i.symbol.clone()), i.mode);
    }
    Some(Shown { syms, tokens: ctx.tokens, ms, coverage: ctx.coverage })
}

/// Baseline: raw text of the target file, centered on the cursor, until the budget.
fn run_window(case: &Case, budget: u32) -> Option<Shown> {
    let t = std::time::Instant::now();
    let ws = &case.ws;
    let fid = *ws.index.by_path.get(&case.file)?;
    let text = ws.text_at(fid, crate::config::Compress::None)?;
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
    for s in &ws.index.files[fid as usize].symbols {
        if s.start_row >= a && s.start_row <= b {
            let mode = if s.end_row <= b { Mode::Full } else { Mode::Window };
            syms.insert((case.file.clone(), s.qual.clone()), mode);
        }
    }
    Some(Shown { syms, tokens: used, ms: t.elapsed().as_secs_f64() * 1000.0, coverage: None })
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
        }
    }
    Some(Shown { syms, tokens: used, ms: t.elapsed().as_secs_f64() * 1000.0, coverage: None })
}

/// (covered, needs, edits shown full, edits, tokens, ms, predicted coverage)
type Row = (usize, usize, usize, usize, u32, f64, Option<f64>);

pub fn evaluate(cases: &[Case], budgets: &[u32], methods: &[&str]) -> Vec<Score> {
    let mut scores = Vec::new();
    for &m in methods {
        for &b in budgets {
            let results: Vec<Row> = cases
                .par_iter()
                .filter_map(|c| {
                    let shown = match m {
                        "novast" => run_novast(c, b, None),
                        "task" => run_task(c, b, None, Some(&c.subject)),
                        "decoy" => run_task(c, b, None, Some(&c.decoy)),
                        "learned" => run_novast(c, b, Some(true)),
                        "ppr" => run_novast(c, b, Some(false)),
                        "window" => run_window(c, b),
                        "skeleton" => run_skeleton(c, b),
                        _ => None,
                    }?;
                    let (cov, need, ef, en) = score_case(c, &shown);
                    Some((cov, need, ef, en, shown.tokens, shown.ms, shown.coverage))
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
                mean_coverage: {
                    let c: Vec<f64> = results.iter().filter_map(|r| r.6).collect();
                    if c.is_empty() {
                        None
                    } else {
                        Some(c.iter().sum::<f64>() / c.len() as f64)
                    }
                },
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
    let scores = evaluate(&cases, &opts.budgets, &["novast", "learned", "ppr", "skeleton", "window"]);
    Ok(Report {
        repo: root.display().to_string(),
        cases: cases.len(),
        needs: cases.iter().map(|c| c.modified.len() + c.used.len()).sum(),
        used: cases.iter().map(|c| c.used.len()).sum(),
        unresolved: cases.iter().map(|c| c.unresolved.len()).sum(),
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
    /// Held-out objective when the learned model (fit on the fit set) values candidates.
    pub holdout_learned: f64,
    /// Held-out objective with the model the configuration started with.
    pub holdout_prior: f64,
    /// Held-out calibration at `budget`: mean predicted coverage vs measured recall.
    pub holdout_predicted: f64,
    pub holdout_recall: f64,
    /// Whether the kept model packs by learned values.
    pub learned_values: bool,
    pub config: Config,
    pub trials: usize,
}

fn objective(cases: &[&Case], budget: u32, learned: Option<bool>) -> f64 {
    let (mut cov, mut need, mut ef, mut en) = (0usize, 0usize, 0usize, 0usize);
    let r: Vec<(usize, usize, usize, usize)> =
        cases.par_iter().filter_map(|c| run_novast(c, budget, learned).map(|s| score_case(c, &s))).collect();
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
    let knobs: [Knob; 7] = [
        ("member_to_free", &[0.25, 0.5, 1.0], |c, v| c.rank.member_to_free = v),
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
        objective(&pick, budget, Some(false))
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
    let mut holdout_after = score(cases, &best.1, false);
    // Guard against overfitting the fit set: keep the starting weights unless the
    // tuned ones are at least as good on the held-out commits.
    if holdout_after + 1e-9 < holdout_before {
        best = (train_before, base.clone());
        holdout_after = holdout_before;
    }
    set(cases, &best.1);
    let holdout: Vec<&Case> = cases.iter().enumerate().filter(|(i, _)| i % 2 == 1).map(|(_, c)| c).collect();
    let holdout_prior = objective(&holdout, budget, None);
    let fit_idx: Vec<usize> = (0..cases.len()).filter(|i| i % 2 == 0).collect();
    let model = train_cases(cases, &fit_idx);
    let mut cfg = best.1.clone();
    cfg.model = model;
    set(cases, &cfg);
    let holdout: Vec<&Case> = cases.iter().enumerate().filter(|(i, _)| i % 2 == 1).map(|(_, c)| c).collect();
    let holdout_learned = objective(&holdout, budget, None);
    // A repo-specific model is kept only if it does at least as well as the prior on held-out commits.
    if holdout_learned + 1e-9 < holdout_prior {
        cfg.model = base.model.clone();
        set(cases, &cfg);
    }
    let holdout: Vec<&Case> = cases.iter().enumerate().filter(|(i, _)| i % 2 == 1).map(|(_, c)| c).collect();
    let (mut pred, mut npred, mut cov, mut need) = (0.0, 0usize, 0usize, 0usize);
    for c in &holdout {
        if let Some(sh) = run_novast(c, budget, None) {
            let (cv, nd, _, _) = score_case(c, &sh);
            cov += cv;
            need += nd;
            if let Some(p) = sh.coverage {
                pred += p;
                npred += 1;
            }
        }
    }
    let holdout_predicted = if npred > 0 { pred / npred as f64 } else { 0.0 };
    let holdout_recall = if need > 0 { cov as f64 / need as f64 } else { 0.0 };
    let learned_values = cfg.model.values;
    let best = (best.0, cfg);
    TuneResult {
        holdout_predicted,
        holdout_recall,
        learned_values,
        budget,
        train_cases: cases.len().div_ceil(2),
        holdout_cases: cases.len() / 2,
        train_before,
        train_after: best.0,
        holdout_before,
        holdout_after,
        holdout_learned,
        holdout_prior,
        config: best.1,
        trials,
    }
}

/// Labeled training rows for one replayed commit, and how many needs had no candidate.
pub fn samples(case: &Case) -> (Vec<Sample>, usize) {
    let mut req = Request::new(case.file.clone(), case.line, 4000);
    req.history_from = case.position;
    let Ok(prep) = context::prepare(&case.ws, &req) else { return (Vec::new(), 0) };
    let ix = &case.ws.index;
    let modified: HashSet<(String, String)> = case.modified.iter().cloned().collect();
    let used: HashMap<&(String, String), usize> =
        case.used.iter().enumerate().flat_map(|(i, u)| u.any.iter().map(move |k| (k, i))).collect();
    let mut hit_mod: HashSet<(String, String)> = HashSet::new();
    let mut hit_used: HashSet<usize> = HashSet::new();
    let mut out = Vec::with_capacity(prep.scored.len());
    for (i, &(id, _)) in prep.scored.iter().enumerate() {
        let s = ix.sym(id);
        let key = (ix.file(id).path.clone(), s.qual.clone());
        let edit = modified.contains(&key);
        let use_of = used.get(&key).copied();
        if edit {
            hit_mod.insert(key);
        }
        hit_used.extend(use_of);
        out.push(Sample { x: prep.features[i], need: edit || use_of.is_some(), edit });
    }
    let outside = (case.modified.len() - hit_mod.len()) + (case.used.len() - hit_used.len());
    (out, outside)
}

/// Fit the relevance model on replayed commits: weights, then the full-body value,
/// then a linear calibration of predicted coverage against measured recall.
pub fn train_cases(cases: &mut [Case], idx: &[usize]) -> Model {
    let parts: Vec<(Vec<Sample>, usize)> = idx.par_iter().map(|&i| samples(&cases[i])).collect();
    let n = parts.len().max(1) as f64;
    let outside = parts.iter().map(|p| p.1 as f64).sum::<f64>() / n;
    let all: Vec<Sample> = parts.into_iter().flat_map(|p| p.0).collect();
    let mut m = model::train(&all, outside);
    finish_model(cases, idx, &mut m);
    m
}

fn with_model(cases: &mut [Case], m: &Model) {
    for c in cases.iter_mut() {
        c.ws.config.model = m.clone();
    }
}

/// Choose `edit_weight` and whether learned values beat rank scores (by the benchmark
/// objective on the training commits), then fit coverage calibration for that mode.
fn finish_model(cases: &mut [Case], idx: &[usize], m: &mut Model) {
    let rank_only = {
        with_model(cases, m);
        let pick: Vec<&Case> = idx.iter().map(|&i| &cases[i]).collect();
        objective(&pick, 4000, Some(false))
    };
    let mut best = (f64::MIN, m.edit_weight);
    for w in [0.5, 1.0, 2.0, 4.0, 8.0, 16.0] {
        m.edit_weight = w;
        with_model(cases, m);
        let pick: Vec<&Case> = idx.iter().map(|&i| &cases[i]).collect();
        let v = objective(&pick, 4000, Some(true));
        if v > best.0 {
            best = (v, w);
        }
    }
    m.edit_weight = best.1;
    m.values = best.0 > rank_only + 0.005;
    m.coverage_scale = 1.0;
    m.coverage_bias = 0.0;
    with_model(cases, m);
    // Least squares: per-case recall ≈ a · predicted + b, over several budgets.
    let pts: Vec<(f64, f64)> = idx
        .par_iter()
        .flat_map_iter(|&i| {
            let c = &cases[i];
            [1000u32, 2000, 4000, 8000].into_iter().filter_map(move |b| {
                let shown = run_novast(c, b, None)?;
                let (cov, need, _, _) = score_case(c, &shown);
                Some((shown.coverage?, cov as f64 / need.max(1) as f64))
            })
        })
        .collect();
    if pts.len() > 8 {
        let n = pts.len() as f64;
        let mx = pts.iter().map(|p| p.0).sum::<f64>() / n;
        let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
        let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
        let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
        if sxx > 1e-9 {
            m.coverage_scale = sxy / sxx;
            m.coverage_bias = my - m.coverage_scale * mx;
        }
    }
    with_model(cases, m);
}

#[derive(Clone, Debug, Serialize)]
pub struct TrainReport {
    pub repos: Vec<String>,
    pub cases: usize,
    pub samples: usize,
    pub positives: usize,
    pub log_loss_need: f64,
    pub log_loss_base: f64,
    pub model: Model,
}

/// Train one model across several repositories (an organization-wide prior).
pub fn train_repos(roots: &[PathBuf], opts: &Options, config: &Config) -> Result<TrainReport> {
    let mut all_cases = Vec::new();
    let mut names = Vec::new();
    for r in roots {
        let cases = collect(r, opts, config)?;
        names.push(format!("{} ({} commits)", r.display(), cases.len()));
        all_cases.extend(cases);
    }
    if all_cases.is_empty() {
        bail!("no usable commits in the given repositories");
    }
    let idx: Vec<usize> = (0..all_cases.len()).collect();
    let parts: Vec<(Vec<Sample>, usize)> = idx.par_iter().map(|&i| samples(&all_cases[i])).collect();
    let all: Vec<Sample> = parts.into_iter().flat_map(|p| p.0).collect();
    let m = train_cases(&mut all_cases, &idx);
    let positives = all.iter().filter(|s| s.need).count();
    let rate = positives as f64 / all.len().max(1) as f64;
    let mut base = vec![0.0; model::NF];
    base[0] = (rate.max(1e-6) / (1.0 - rate).max(1e-6)).ln();
    Ok(TrainReport {
        repos: names,
        cases: all_cases.len(),
        samples: all.len(),
        positives,
        log_loss_need: model::log_loss(&m.need, &all, |s| s.need),
        log_loss_base: model::log_loss(&base, &all, |s| s.need),
        model: m,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionScore {
    pub budget: u32,
    pub cases: usize,
    /// Union recall over all visits, each call re-sending everything.
    pub recall_plain: f64,
    /// Union recall when later calls skip definitions already sent unchanged.
    pub recall_delta: f64,
    pub tokens_per_session: f64,
}

/// Replay each multi-hunk commit as a session visiting every hunk of the target file.
pub fn sessions(cases: &[Case], budget: u32) -> SessionScore {
    let multi: Vec<&Case> = cases.iter().filter(|c| c.visits.len() >= 2).collect();
    let r: Vec<(usize, usize, usize, u32)> = multi
        .par_iter()
        .map(|c| {
            let mut out = [0usize; 2];
            let mut need = 0;
            let mut tokens = 0;
            for (k, delta) in [false, true].into_iter().enumerate() {
                let mut seen: HashMap<(String, String), u64> = HashMap::new();
                let mut shown = Shown { syms: HashMap::new(), tokens: 0, ms: 0.0, coverage: None };
                for &line in &c.visits {
                    let mut req = Request::new(c.file.clone(), line, budget);
                    req.history_from = c.position;
                    if delta {
                        req.seen = seen.clone();
                    }
                    let Ok(ctx) = context::build(&c.ws, &req) else { continue };
                    if delta {
                        context::remember(&mut seen, &ctx);
                    }
                    tokens += if k == 1 { ctx.tokens } else { 0 };
                    for i in &ctx.included {
                        let e = shown.syms.entry((i.file.clone(), i.symbol.clone())).or_insert(i.mode);
                        if i.mode == Mode::Full {
                            *e = Mode::Full;
                        }
                    }
                }
                let (cov, nd, _, _) = score_case(c, &shown);
                out[k] = cov;
                need = nd;
            }
            (out[0], out[1], need, tokens)
        })
        .collect();
    let need: usize = r.iter().map(|x| x.2).sum();
    let n = r.len().max(1) as f64;
    SessionScore {
        budget,
        cases: r.len(),
        recall_plain: r.iter().map(|x| x.0).sum::<usize>() as f64 / need.max(1) as f64,
        recall_delta: r.iter().map(|x| x.1).sum::<usize>() as f64 / need.max(1) as f64,
        tokens_per_session: r.iter().map(|x| x.3 as f64).sum::<f64>() / n,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct LevelScore {
    pub level: crate::config::Compress,
    pub recall: f64,
    pub edit_recall: f64,
    pub mean_tokens: f64,
    /// Tokens of the whole files the context drew from (what pasting them would cost).
    pub mean_file_tokens: f64,
    /// 1 − sent / those files.
    pub vs_files: f64,
    /// 1 − sent / the whole repository.
    pub vs_repo: f64,
    /// Share of contexts that used aliases.
    pub aliased: f64,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct OutputScore {
    /// Definitions changed by the replayed commits.
    pub edits: usize,
    /// Tokens to write each changed file out in full.
    pub file_rewrite: u64,
    /// Tokens as `replace_symbol` operations (whole new definitions).
    pub replace_symbol: u64,
    /// Tokens as `edit_symbol` operations (changed lines only).
    pub edit_symbol: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct CompressionReport {
    pub budget: u32,
    pub cases: usize,
    pub repo_tokens: u64,
    pub levels: Vec<LevelScore>,
    pub output: OutputScore,
}

fn json_tokens(tok: &crate::tokens::Tokenizer, v: &serde_json::Value) -> u64 {
    tok.count(&v.to_string()) as u64
}

/// The commit's change to one definition, as the smallest unique `find`/`replace` pairs.
fn edit_symbol_ops(file: &str, qual: &str, old: &str, new: &str) -> Vec<serde_json::Value> {
    let old_lines: Vec<&str> = old.lines().collect();
    let diff = similar::TextDiff::from_lines(old, new);
    let mut ops = Vec::new();
    for group in diff.grouped_ops(0) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else { continue };
        let (o0, o1) = (first.old_range().start, last.old_range().end);
        let (n0, n1) = (first.new_range().start, last.new_range().end);
        let new_lines: Vec<&str> = new.lines().collect();
        // Grow context until `find` is unique (and non-empty) within the old definition.
        let (mut a, mut b) = (o0, o1);
        let (mut na, mut nb) = (n0, n1);
        loop {
            let find = old_lines[a..b].join("\n");
            if !find.trim().is_empty() && old.matches(find.as_str()).count() == 1 {
                break;
            }
            let grew = if a > 0 {
                a -= 1;
                na -= 1;
                true
            } else if b < old_lines.len() {
                b += 1;
                nb += 1;
                true
            } else {
                false
            };
            if !grew {
                break;
            }
        }
        let find = old_lines[a..b.min(old_lines.len())].join("\n");
        let replace = new_lines[na.min(new_lines.len())..nb.min(new_lines.len())].join("\n");
        ops.push(serde_json::json!({"op": "edit_symbol", "file": file, "symbol": qual, "find": find, "replace": replace}));
    }
    ops
}

fn output_savings(root: &Path, cases: &[Case]) -> OutputScore {
    let mut out = OutputScore::default();
    let tok = crate::tokens::Tokenizer(crate::config::TokenizerKind::O200k);
    for c in cases {
        let mut files: Vec<&str> = c.modified.iter().map(|(f, _)| f.as_str()).collect();
        files.sort();
        files.dedup();
        for f in files {
            let Ok(new_text) = git::git(root, &["show", &format!("{}:{}", c.commit, f)]) else { continue };
            let Some(&fid) = c.ws.index.by_path.get(f) else { continue };
            let Some(old_text) = c.ws.source.read(f) else { continue };
            let Some(new_ix) = index_one(f, &new_text) else { continue };
            let rewrite = json_tokens(&tok, &serde_json::json!({"op": "create_file", "file": f, "code": new_text}));
            let edits_before = out.edits;
            for (mf, q) in c.modified.iter().filter(|(mf, _)| mf == f) {
                let _ = mf;
                let Some(os) = c.ws.index.files[fid as usize].symbols.iter().find(|s| &s.qual == q) else { continue };
                let Some(ns) = new_ix.symbols.iter().find(|s| &s.qual == q) else { continue };
                let old_sym = &old_text[os.start_byte as usize..os.end_byte as usize];
                let new_sym = &new_text[ns.start_byte as usize..ns.end_byte as usize];
                out.edits += 1;
                out.replace_symbol +=
                    json_tokens(&tok, &serde_json::json!({"op": "replace_symbol", "file": f, "symbol": q, "code": new_sym}));
                let ops = edit_symbol_ops(f, q, old_sym, new_sym);
                let edit_cost: u64 = ops.iter().map(|o| json_tokens(&tok, o)).sum();
                let full_cost = json_tokens(&tok, &serde_json::json!({"op": "replace_symbol", "file": f, "symbol": q, "code": new_sym}));
                // A model would pick the cheaper form; so does the measurement.
                out.edit_symbol += edit_cost.min(full_cost);
            }
            if out.edits > edits_before {
                out.file_rewrite += rewrite;
            }
        }
    }
    out
}

/// (covered, needs, edits shown full, edits, tokens sent, tokens of drawn-on files, aliased)
type CompRow = (usize, usize, usize, usize, u32, u64, bool);

/// Recall and token reduction per compression level at one budget, plus output savings.
pub fn compression(root: &Path, cases: &mut [Case], budget: u32) -> CompressionReport {
    use crate::config::Compress;
    let top = git::toplevel(root).unwrap_or_else(|| root.to_path_buf());
    let repo_tokens: u64 = cases
        .first()
        .map(|c| {
            let ws = &c.ws;
            (0..ws.index.files.len() as u32)
                .into_par_iter()
                .filter_map(|f| ws.source.read(&ws.index.files[f as usize].path).map(|t| ws.tok.count(&t) as u64))
                .sum()
        })
        .unwrap_or(0);
    let mut levels = Vec::new();
    let saved: Vec<Compress> = cases.iter().map(|c| c.ws.config.compress).collect();
    for level in [Compress::None, Compress::Safe, Compress::Max] {
        for c in cases.iter_mut() {
            c.ws.config.compress = level;
        }
        let rows: Vec<CompRow> = cases
            .par_iter()
            .filter_map(|c| {
                let mut req = Request::new(c.file.clone(), c.line, budget);
                req.history_from = c.position;
                let ctx = context::build(&c.ws, &req).ok()?;
                let mut shown = Shown { syms: HashMap::new(), tokens: ctx.tokens, ms: 0.0, coverage: None };
                let mut files: HashSet<&str> = HashSet::new();
                for i in &ctx.included {
                    shown.syms.insert((i.file.clone(), i.symbol.clone()), i.mode);
                    files.insert(i.file.as_str());
                }
                files.insert(c.file.as_str());
                let file_tokens: u64 = files.iter().filter_map(|f| c.ws.source.read(f)).map(|t| c.ws.tok.count(&t) as u64).sum();
                let (cov, need, ef, en) = score_case(c, &shown);
                Some((cov, need, ef, en, ctx.tokens, file_tokens, !ctx.aliases.is_empty()))
            })
            .collect();
        let n = rows.len().max(1) as f64;
        let sum = |f: fn(&CompRow) -> f64| rows.iter().map(f).sum::<f64>();
        let need = sum(|r| r.1 as f64).max(1.0);
        let en = sum(|r| r.3 as f64).max(1.0);
        let sent = sum(|r| r.4 as f64);
        let files = sum(|r| r.5 as f64).max(1.0);
        levels.push(LevelScore {
            level,
            recall: sum(|r| r.0 as f64) / need,
            edit_recall: sum(|r| r.2 as f64) / en,
            mean_tokens: sent / n,
            mean_file_tokens: files / n,
            vs_files: 1.0 - sent / files,
            vs_repo: if repo_tokens > 0 { 1.0 - (sent / n) / repo_tokens as f64 } else { 0.0 },
            aliased: sum(|r| r.6 as u8 as f64) / n,
        });
    }
    for (c, l) in cases.iter_mut().zip(saved) {
        c.ws.config.compress = l;
    }
    CompressionReport { budget, cases: cases.len(), repo_tokens, levels, output: output_savings(&top, cases) }
}

#[derive(Clone, Debug, Serialize)]
pub struct PagerScore {
    pub method: String,
    pub recall: f64,
    pub edit_recall: f64,
    /// Mean tokens actually sent per case (base + table of contents + expansions).
    pub mean_tokens: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct PagerReport {
    pub base_budget: u32,
    pub toc_budget: u32,
    pub cases: usize,
    pub scores: Vec<PagerScore>,
}

fn shown_from(ctx: &context::Context, extra: &[(String, String)]) -> Shown {
    let mut syms = HashMap::new();
    for i in &ctx.included {
        syms.insert((i.file.clone(), i.symbol.clone()), i.mode);
    }
    for (f, q) in extra {
        syms.insert((f.clone(), q.clone()), Mode::Full);
    }
    Shown { syms, tokens: ctx.tokens, ms: 0.0, coverage: None }
}

/// (method, covered, needs, edits shown full, edits, tokens)
type PagerRow = (String, usize, usize, usize, usize, u32);

/// Pull-based context: a small base plus a table of contents, then expansions.
/// `oracle` expands exactly the entries the commit needed (the best an agent can do);
/// `top-k` expands the first k entries blindly (a lazy agent).
pub fn pager(cases: &[Case], base_budget: u32, toc_budget: u32, packed: &[u32]) -> PagerReport {
    let rows: Vec<Vec<PagerRow>> = cases
        .par_iter()
        .filter_map(|c| {
            let mut req = Request::new(c.file.clone(), c.line, base_budget);
            req.history_from = c.position;
            let p = context::pointer(&c.ws, &req, toc_budget).ok()?;
            let mut out = Vec::new();
            let mut push = |name: String, extra: Vec<(String, String)>, cost: u32| {
                let (cov, need, ef, en) = score_case(c, &shown_from(&p.base, &extra));
                out.push((name, cov, need, ef, en, p.tokens + cost));
            };
            push("pointer, no expansion".into(), Vec::new(), 0);
            let used: HashMap<&(String, String), usize> =
                c.used.iter().enumerate().flat_map(|(i, u)| u.any.iter().map(move |k| (k, i))).collect();
            let modified: HashSet<(&str, &str)> = c.modified.iter().map(|(f, q)| (f.as_str(), q.as_str())).collect();
            let mut want = Vec::new();
            let mut cost = 0;
            let mut got: HashSet<usize> = HashSet::new();
            for e in &p.toc {
                let use_of = used.get(&(e.file.clone(), e.symbol.clone()));
                let needed = modified.contains(&(e.file.as_str(), e.symbol.as_str())) || use_of.map(|u| got.insert(*u)).unwrap_or(false);
                if needed {
                    want.push((e.file.clone(), e.symbol.clone()));
                    cost += e.tokens + 8; // handle in the request + file header in the reply
                }
            }
            push("pointer + oracle agent".into(), want, cost);
            // A model-guided agent: expands what the learned model thinks is likely needed.
            for th in [0.25f64, 0.15] {
                let take: Vec<&context::TocEntry> = p.toc.iter().filter(|e| e.p_need >= th).collect();
                let cost: u32 = take.iter().map(|e| e.tokens + 8).sum();
                push(format!("pointer + p≥{th:.2} agent"), take.iter().map(|e| (e.file.clone(), e.symbol.clone())).collect(), cost);
            }
            for k in [3usize, 8] {
                let take: Vec<&context::TocEntry> = p.toc.iter().take(k).collect();
                let cost: u32 = take.iter().map(|e| e.tokens + 8).sum();
                push(format!("pointer + top-{k} agent"), take.iter().map(|e| (e.file.clone(), e.symbol.clone())).collect(), cost);
            }
            for &b in packed {
                let mut r = Request::new(c.file.clone(), c.line, b);
                r.history_from = c.position;
                if let Ok(ctx) = context::build(&c.ws, &r) {
                    let (cov, need, ef, en) = score_case(c, &shown_from(&ctx, &[]));
                    out.push((format!("push, packed {b}"), cov, need, ef, en, ctx.tokens));
                }
            }
            Some(out)
        })
        .collect();
    let mut order: Vec<String> = Vec::new();
    let mut agg: HashMap<String, (usize, usize, usize, usize, f64, usize)> = HashMap::new();
    for r in &rows {
        for (m, cov, need, ef, en, t) in r {
            if !order.contains(m) {
                order.push(m.clone());
            }
            let a = agg.entry(m.clone()).or_default();
            a.0 += cov;
            a.1 += need;
            a.2 += ef;
            a.3 += en;
            a.4 += *t as f64;
            a.5 += 1;
        }
    }
    let scores = order
        .into_iter()
        .map(|m| {
            let a = agg[&m];
            PagerScore {
                method: m,
                recall: a.0 as f64 / a.1.max(1) as f64,
                edit_recall: a.2 as f64 / a.3.max(1) as f64,
                mean_tokens: a.4 / a.5.max(1) as f64,
            }
        })
        .collect();
    PagerReport { base_budget, toc_budget, cases: rows.len(), scores }
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct MechanicalReport {
    /// Commits looked at (touching 1–12 existing source files).
    pub scanned: usize,
    /// Commits whose whole change is a consistent identifier renaming.
    pub renames: usize,
    /// Of those, single-name renames `novast rename` reproduced byte for byte.
    pub reproduced: usize,
    pub examples: Vec<String>,
}

/// How much of the history needed no model: pure renames, and whether the codemod
/// reproduces them exactly from the parent tree.
pub fn mechanical(root: &Path, max_commits: usize, config: &Config) -> Result<MechanicalReport> {
    let top: PathBuf = git::toplevel(root).ok_or_else(|| anyhow::anyhow!("{} is not a git repository", root.display()))?;
    let history = Arc::new(History::load(&top, max_commits));
    let mut cache = BlobCache::default();
    let mut rep = MechanicalReport::default();
    for (commit, files) in &history.commits {
        let code: Vec<&String> = files.iter().filter(|f| Lang::from_path(Path::new(f)).is_some() && !is_vendored(f)).collect();
        if code.is_empty() || code.len() > 12 {
            continue;
        }
        let parent = format!("{commit}^");
        let mut pairs = Vec::new();
        let mut ok = true;
        for f in &code {
            match (git::git(&top, &["show", &format!("{parent}:{f}")]), git::git(&top, &["show", &format!("{commit}:{f}")])) {
                (Ok(a), Ok(b)) => pairs.push(((*f).clone(), a, b)),
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        rep.scanned += 1;
        let Some(map) = crate::codemod::detect_rename(&pairs) else { continue };
        rep.renames += 1;
        let short = &commit[..8.min(commit.len())];
        let names: Vec<String> = map.iter().map(|(a, b)| format!("{a}→{b}")).collect();
        if map.len() != 1 {
            rep.examples.push(format!("{short} {} names at once ({}): not attempted", map.len(), names.join(", ")));
            continue;
        }
        let (old, new) = map.iter().next().unwrap();
        let Ok((index, src)) = snapshot(&top, &parent, &mut cache) else { continue };
        let ws = Workspace::from_parts(top.clone(), index, Arc::new(src), config.clone(), history.clone());
        let plan = match crate::codemod::rename(&ws, old, new, None) {
            Ok(p) => p,
            Err(e) => {
                rep.examples.push(format!("{short} {old}→{new}: not reproduced ({e})"));
                continue;
            }
        };
        let want: HashMap<&str, &str> = pairs.iter().map(|(f, _, b)| (f.as_str(), b.as_str())).collect();
        let exact = !plan.changes.is_empty()
            && plan.changes.iter().all(|c| want.get(c.path.as_str()) == Some(&c.after.as_str()))
            && want.keys().all(|f| plan.changes.iter().any(|c| c.path == *f));
        if exact {
            rep.reproduced += 1;
            rep.examples.push(format!("{short} {old}→{new}: reproduced exactly ({} files)", plan.changes.len()));
        } else {
            let touched: Vec<&str> = plan.changes.iter().map(|c| c.path.as_str()).collect();
            rep.examples.push(format!("{short} {old}→{new}: differs (tool touched {} files, commit {})", touched.len(), want.len()));
        }
    }
    Ok(rep)
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct MissingReport {
    /// Commits replayed (2–12 files) and files hidden one at a time.
    pub commits: usize,
    pub hidden: usize,
    /// Hidden file was the first / among the first three suggestions.
    pub hit1: f64,
    pub hit3: f64,
    /// Same, always suggesting the most frequently changed files.
    pub popular1: f64,
    pub popular3: f64,
    /// At each confidence threshold: (threshold, share of hidden files caught by a warning,
    /// share of complete commits that would get a false warning).
    pub thresholds: Vec<(f64, f64, f64)>,
}

/// Leave one file out of each past commit and ask what is missing, using only older history.
/// `limit` commits are replayed.
pub fn missing_files(root: &Path, limit: usize) -> MissingReport {
    let top = git::toplevel(root).unwrap_or_else(|| root.to_path_buf());
    let h = History::load(&top, HISTORY_COMMITS);
    let picks: Vec<usize> =
        (0..h.commits.len()).filter(|&i| (2..=12).contains(&h.commits[i].1.len()) && i + 50 < h.commits.len()).take(limit).collect();
    const TH: [f64; 4] = [0.3, 0.4, 0.5, 0.6];
    struct R {
        n: usize,
        h: [usize; 4],
        caught: [usize; 4],
        alarm: [bool; 4],
    }
    let rows: Vec<R> = picks
        .par_iter()
        .map(|&i| {
            let files = &h.commits[i].1;
            // Files that existed before this commit, i.e. appear in older history.
            let mut count: HashMap<&str, usize> = HashMap::new();
            for f in h.commits[i + 1..].iter().flat_map(|c| &c.1) {
                *count.entry(f).or_default() += 1;
            }
            let mut popular: Vec<(&str, usize)> = count.iter().map(|(f, n)| (*f, *n)).collect();
            popular.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let known = |f: &str| count.contains_key(f);
            let mut r = R { n: 0, h: [0; 4], caught: [0; 4], alarm: [false; 4] };
            for hide in files.iter().filter(|f| known(f)) {
                let rest: Vec<String> = files.iter().filter(|f| *f != hide).cloned().collect();
                let m = crate::task::missing(&h, &rest, i + 1, known);
                let pop: Vec<&str> = popular.iter().map(|x| x.0).filter(|f| !rest.iter().any(|r| r == f)).take(3).collect();
                let at = m.iter().position(|x| &x.file == hide);
                r.n += 1;
                r.h[0] += (at == Some(0)) as usize;
                r.h[1] += at.map(|p| p < 3).unwrap_or(false) as usize;
                r.h[2] += (pop.first() == Some(&hide.as_str())) as usize;
                r.h[3] += pop.contains(&hide.as_str()) as usize;
                for (k, t) in TH.iter().enumerate() {
                    r.caught[k] += m.iter().take(3).any(|x| &x.file == hide && x.confidence >= *t) as usize;
                }
            }
            let full = crate::task::missing(&h, files, i + 1, known);
            for (k, t) in TH.iter().enumerate() {
                r.alarm[k] = full.first().map(|x| x.confidence >= *t).unwrap_or(false);
            }
            r
        })
        .collect();
    let hidden: usize = rows.iter().map(|r| r.n).sum();
    let share = |k: usize| rows.iter().map(|r| r.h[k]).sum::<usize>() as f64 / hidden.max(1) as f64;
    MissingReport {
        commits: rows.len(),
        hidden,
        hit1: share(0),
        hit3: share(1),
        popular1: share(2),
        popular3: share(3),
        thresholds: TH
            .iter()
            .enumerate()
            .map(|(k, t)| {
                let caught = rows.iter().map(|r| r.caught[k]).sum::<usize>() as f64 / hidden.max(1) as f64;
                let alarms = rows.iter().filter(|r| r.alarm[k]).count() as f64 / rows.len().max(1) as f64;
                (*t, caught, alarms)
            })
            .collect(),
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct LocateScore {
    pub method: String,
    /// Share of commits where one of the first 1 / 3 / 10 files was really changed.
    pub hit: [f64; 3],
}

/// Give `locate` nothing but each commit's subject, on the tree before the commit.
pub fn locating(cases: &[Case]) -> Vec<LocateScore> {
    let methods: [(&str, f64, f64, bool); 5] = [
        ("words + memory", 1.0, 1.0, false),
        ("words only", 0.0, 1.0, false),
        ("memory only", 1.0, 0.0, false),
        ("wrong task", 1.0, 1.0, true),
        ("busiest files", 0.0, 0.0, false),
    ];
    methods
        .iter()
        .map(|&(name, mem, words, decoy)| {
            let hits: Vec<[bool; 3]> = cases
                .par_iter()
                .map(|c| {
                    let h = &c.ws.history;
                    let truth: HashSet<&str> = h.commits[c.position - 1].1.iter().map(String::as_str).collect();
                    let ranked: Vec<String> = if name == "busiest files" {
                        let mut n: HashMap<&str, usize> = HashMap::new();
                        for f in h.commits[c.position..].iter().flat_map(|x| &x.1).filter(|f| c.ws.index.by_path.contains_key(*f)) {
                            *n.entry(f).or_default() += 1;
                        }
                        let mut v: Vec<(&str, usize)> = n.into_iter().collect();
                        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
                        v.into_iter().take(10).map(|x| x.0.to_string()).collect()
                    } else {
                        let task = if decoy { &c.decoy } else { &c.subject };
                        crate::task::locate(&c.ws.index, h, task, c.position, mem, words).into_iter().take(10).map(|p| p.file).collect()
                    };
                    let at = ranked.iter().position(|f| truth.contains(f.as_str())).unwrap_or(usize::MAX);
                    [at < 1, at < 3, at < 10]
                })
                .collect();
            let n = hits.len().max(1) as f64;
            LocateScore { method: name.to_string(), hit: [0, 1, 2].map(|k| hits.iter().filter(|h| h[k]).count() as f64 / n) }
        })
        .collect()
}
