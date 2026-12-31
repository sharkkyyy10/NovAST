//! Relevance ranking: personalized PageRank over the symbol reference graph,
//! seeded at the target and blended with git co-change.
//!
//! Anything summed here is held in a `BTreeMap`. Floating-point sums depend on the order of
//! their terms, and a `HashMap` has a new order each time: scores moved in the last digit and
//! near-ties swapped places, so the same request could give two different lists.

use crate::config::Rank;
use crate::index::{Index, SymId};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

pub struct Seeds {
    pub target: Option<SymId>,
    /// Names referenced at the cursor when it is not inside any symbol.
    pub loose_refs: Vec<String>,
    pub file: u32,
    pub cochange: BTreeMap<String, f64>,
    /// Definitions the task's words point at.
    pub task: Vec<(SymId, f64)>,
    /// Files changed by similar past commits.
    pub memory: BTreeMap<String, f64>,
}

/// Spread `share` over files in proportion to their score, evenly inside each file.
fn spread_files(ix: &Index, m: &mut BTreeMap<SymId, f64>, files: &BTreeMap<String, f64>, share: f64) {
    let known: Vec<(u32, f64)> = files.iter().filter_map(|(p, s)| ix.by_path.get(p).map(|&f| (f, *s))).collect();
    let total: f64 = known.iter().map(|x| x.1).sum();
    if total <= 0.0 {
        return;
    }
    for (f, score) in known {
        let n = ix.files[f as usize].symbols.len();
        for i in 0..n {
            *m.entry((f, i as u32)).or_default() += share * score / total / n as f64;
        }
    }
}

const MAX_NODES: usize = 10_000;

fn out_edges(ix: &Index, id: SymId, w: &Rank, out: &mut Vec<(SymId, f64)>) {
    out.clear();
    let s = ix.sym(id);
    for name in &s.refs {
        let (base, member) = crate::parse::ref_base(name);
        // `x` and `.x` both present: the bare form already links fully.
        if member && s.refs.binary_search_by(|r| r.as_str().cmp(base)).is_ok() {
            continue;
        }
        let Some(defs) = ix.defs.get(base) else { continue };
        if defs.len() > w.max_defs {
            continue;
        }
        let share = 1.0 / defs.len() as f64;
        for &d in defs {
            if d == id {
                continue;
            }
            let lw = if member && ix.sym(d).parent.is_none() { w.member_to_free } else { 1.0 };
            if lw <= 0.0 {
                continue;
            }
            let local = if d.0 == id.0 { w.same_file } else { 1.0 };
            out.push((d, share * local * lw));
        }
    }
    if w.reverse > 0.0 {
        let ndefs = ix.defs.get(&s.name).map(|v| v.len()).unwrap_or(1);
        if ndefs <= w.max_defs {
            let refs = ix.callers(id, w.member_to_free);
            if refs.len() <= 300 {
                let share = w.reverse / ndefs as f64;
                for &(r, lw) in &refs {
                    if r != id {
                        let local = if r.0 == id.0 { w.same_file } else { 1.0 };
                        out.push((r, share * local * lw));
                    }
                }
            }
        }
    }
    if let Some(p) = s.parent {
        out.push(((id.0, p), 0.5));
    }
}

/// Personalized PageRank restricted to the neighborhood reachable from the seeds.
pub fn personalized(ix: &Index, seeds: &Seeds, w: &Rank) -> HashMap<SymId, f64> {
    // Restart distribution.
    let mut restart: BTreeMap<SymId, f64> = BTreeMap::new();
    let add = |m: &mut BTreeMap<SymId, f64>, id: SymId, v: f64| *m.entry(id).or_default() += v;
    let file_syms: Vec<SymId> = (0..ix.files[seeds.file as usize].symbols.len()).map(|i| (seeds.file, i as u32)).collect();
    let mut core = 1.0 - w.file_share - w.cochange_share;
    match seeds.target {
        Some(t) => add(&mut restart, t, core),
        None => {
            let mut hits: Vec<SymId> = Vec::new();
            for n in &seeds.loose_refs {
                let d = ix.targets(n, w.member_to_free);
                if d.len() <= w.max_defs {
                    hits.extend(d.into_iter().map(|x| x.0));
                }
            }
            if hits.is_empty() {
                hits = file_syms.clone();
            }
            let share = core / hits.len().max(1) as f64;
            for h in hits {
                add(&mut restart, h, share);
            }
        }
    }
    if !file_syms.is_empty() {
        let share = w.file_share / file_syms.len() as f64;
        for &s in &file_syms {
            add(&mut restart, s, share);
        }
    } else {
        core += w.file_share;
    }
    let total_co: f64 = seeds.cochange.values().sum();
    if total_co > 0.0 {
        for (path, score) in &seeds.cochange {
            if let Some(&fi) = ix.by_path.get(path) {
                let n = ix.files[fi as usize].symbols.len();
                if n == 0 {
                    continue;
                }
                let share = w.cochange_share * score / total_co / n as f64;
                for i in 0..n {
                    add(&mut restart, (fi, i as u32), share);
                }
            }
        }
    }
    let _ = core;
    // The task adds mass on top; normalization below turns it into a share.
    let words: f64 = seeds.task.iter().map(|x| x.1).sum();
    if words > 0.0 {
        for &(id, s) in &seeds.task {
            add(&mut restart, id, w.task_share * s / words);
        }
    }
    spread_files(ix, &mut restart, &seeds.memory, w.memory_share);
    let norm: f64 = restart.values().sum();
    if norm <= 0.0 {
        return HashMap::new();
    }
    for v in restart.values_mut() {
        *v /= norm;
    }

    // Neighborhood by BFS from the restart set.
    let mut ids: Vec<SymId> = Vec::new();
    let mut pos: HashMap<SymId, usize> = HashMap::new();
    let mut q: VecDeque<(SymId, u32)> = VecDeque::new();
    for &s in restart.keys() {
        pos.insert(s, ids.len());
        ids.push(s);
        q.push_back((s, 0));
    }
    let mut buf = Vec::new();
    let mut adj: Vec<Vec<(usize, f64)>> = Vec::new();
    let mut expanded: HashSet<usize> = HashSet::new();
    while let Some((id, depth)) = q.pop_front() {
        let i = pos[&id];
        if !expanded.insert(i) {
            continue;
        }
        out_edges(ix, id, w, &mut buf);
        let mut row = Vec::with_capacity(buf.len());
        for &(to, wt) in &buf {
            let j = match pos.get(&to) {
                Some(&j) => j,
                None => {
                    if ids.len() >= MAX_NODES {
                        continue;
                    }
                    let j = ids.len();
                    pos.insert(to, j);
                    ids.push(to);
                    if depth < 3 {
                        q.push_back((to, depth + 1));
                    }
                    j
                }
            };
            row.push((j, wt));
        }
        if adj.len() <= i {
            adj.resize_with(i + 1, Vec::new);
        }
        adj[i] = row;
    }
    adj.resize_with(ids.len(), Vec::new);
    let r: Vec<f64> = ids.iter().map(|id| restart.get(id).copied().unwrap_or(0.0)).collect();
    let scores = power_iterate(&adj, &r, w.teleport, w.iterations);
    ids.into_iter().zip(scores).filter(|(_, s)| *s > 0.0).collect()
}

/// Global PageRank (uniform restart) — cursor-independent, so its output is stable.
pub fn global(ix: &Index, w: &Rank) -> HashMap<SymId, f64> {
    let mut ids: Vec<SymId> = Vec::new();
    let mut pos: HashMap<SymId, usize> = HashMap::new();
    for (fi, f) in ix.files.iter().enumerate() {
        for si in 0..f.symbols.len() {
            pos.insert((fi as u32, si as u32), ids.len());
            ids.push((fi as u32, si as u32));
        }
    }
    let mut buf = Vec::new();
    let adj: Vec<Vec<(usize, f64)>> = ids
        .iter()
        .map(|&id| {
            out_edges(ix, id, w, &mut buf);
            buf.iter().filter_map(|(to, wt)| pos.get(to).map(|&j| (j, *wt))).collect()
        })
        .collect();
    let n = ids.len().max(1) as f64;
    let r = vec![1.0 / n; ids.len()];
    let scores = power_iterate(&adj, &r, 0.15, w.iterations);
    ids.into_iter().zip(scores).collect()
}

fn power_iterate(adj: &[Vec<(usize, f64)>], restart: &[f64], teleport: f64, iters: usize) -> Vec<f64> {
    let n = adj.len();
    let sums: Vec<f64> = adj.iter().map(|row| row.iter().map(|(_, w)| w).sum()).collect();
    let mut p = restart.to_vec();
    let mut next = vec![0.0; n];
    for _ in 0..iters {
        next.iter_mut().zip(restart).for_each(|(x, r)| *x = teleport * r);
        let mut dangling = 0.0;
        for i in 0..n {
            if p[i] == 0.0 {
                continue;
            }
            if sums[i] <= 0.0 {
                dangling += p[i];
                continue;
            }
            let m = (1.0 - teleport) * p[i] / sums[i];
            for &(j, w) in &adj[i] {
                next[j] += m * w;
            }
        }
        if dangling > 0.0 {
            let d = (1.0 - teleport) * dangling;
            next.iter_mut().zip(restart).for_each(|(x, r)| *x += d * r);
        }
        let delta: f64 = p.iter().zip(&next).map(|(a, b)| (a - b).abs()).sum();
        std::mem::swap(&mut p, &mut next);
        if delta < 1e-7 {
            break;
        }
    }
    p
}
