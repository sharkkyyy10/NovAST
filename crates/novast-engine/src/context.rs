//! Context assembly: rank → pack → render.
//!
//! Output is cache-friendly by construction: files appear in path order with the
//! target file last, and the optional repo map (cursor-independent) comes first, so
//! consecutive requests share a long identical prefix.

use crate::index::SymId;
use crate::knapsack::{self, Gate, Item};
use crate::lang::SymKind;
use crate::parse::Symbol;
use crate::rank::{self, Seeds};
use crate::workspace::{Text, Workspace};
use anyhow::{bail, Result};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

pub const ELLIPSIS: &str = "⋮";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Whole definition.
    Full,
    /// Definition with its body hidden.
    Signature,
    /// Container header and closing line only.
    Header,
    /// Target too large for the budget: header plus the rows around the cursor.
    Window,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub file: String,
    /// 1-based line.
    pub line: u32,
    pub budget: u32,
    /// Share of the budget for the cursor-independent repo map (0 disables it).
    pub map_ratio: f64,
    pub line_numbers: bool,
    /// Only use history older than this commit position (history replay).
    pub history_from: usize,
}

impl Request {
    pub fn new(file: impl Into<String>, line: u32, budget: u32) -> Request {
        Request { file: file.into(), line, budget, map_ratio: 0.0, line_numbers: false, history_from: 0 }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Included {
    pub file: String,
    pub symbol: String,
    pub kind: &'static str,
    pub mode: Mode,
    pub score: f64,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Context {
    pub text: String,
    pub tokens: u32,
    pub budget: u32,
    pub target: Option<String>,
    pub file: String,
    pub line: u32,
    pub included: Vec<Included>,
    pub millis: u128,
}

impl Context {
    pub fn has(&self, file: &str, qual: &str) -> Option<Mode> {
        self.included.iter().find(|i| i.file == file && i.symbol == qual).map(|i| i.mode)
    }
}

/// Rows shown for each (file) — union of every included piece.
#[derive(Default)]
struct Masks {
    files: BTreeMap<u32, Vec<bool>>,
}

impl Masks {
    fn show(&mut self, ws: &Workspace, file: u32, lo: u32, hi: u32) {
        let rows = ws.index.files[file as usize].lines.max(hi + 1) as usize;
        let m = self.files.entry(file).or_insert_with(|| vec![false; rows]);
        if m.len() < rows {
            m.resize(rows, false);
        }
        for r in lo..=hi {
            m[r as usize] = true;
        }
    }

    fn apply(&mut self, ws: &Workspace, file: u32, s: &Symbol, mode: Mode, window: Option<(u32, u32)>) {
        let hide = if mode == Mode::Window { Some(window_bounds(s)) } else { s.hide };
        match (mode, hide) {
            (Mode::Full, _) | (_, None) => self.show(ws, file, s.start_row, s.end_row),
            (Mode::Signature | Mode::Header, Some((lo, hi))) => {
                if lo > s.start_row {
                    self.show(ws, file, s.start_row, lo - 1);
                }
                if hi < s.end_row {
                    self.show(ws, file, hi + 1, s.end_row);
                }
            }
            (Mode::Window, Some((lo, hi))) => {
                if lo > s.start_row {
                    self.show(ws, file, s.start_row, lo - 1);
                }
                if let Some((a, b)) = window {
                    self.show(ws, file, a.max(lo), b.min(hi));
                }
                if hi < s.end_row {
                    self.show(ws, file, hi + 1, s.end_row);
                }
            }
        }
    }
}

/// Rows a window may choose from: the body interior, or everything but the first and
/// last row for definitions without a body.
fn window_bounds(s: &Symbol) -> (u32, u32) {
    s.hide.unwrap_or((s.start_row + 1, s.end_row.saturating_sub(1).max(s.start_row + 1)))
}

/// Grow rows `[a, b]` around `row` inside `[lo, hi]` while the cost stays within `cap`.
fn grow_window(text: &Text, lo: u32, hi: u32, row: u32, fixed: u32, cap: u32) -> (u32, u32, u32) {
    let start = row.clamp(lo, hi.max(lo));
    let (mut a, mut b) = (start, start);
    let mut used = fixed + text.cost(a, b);
    loop {
        let mut grew = false;
        if a > lo && used + text.cost(a - 1, a - 1) <= cap {
            a -= 1;
            used += text.cost(a, a);
            grew = true;
        }
        if b < hi && used + text.cost(b + 1, b + 1) <= cap {
            b += 1;
            used += text.cost(b, b);
            grew = true;
        }
        if !grew {
            break;
        }
    }
    (a, b, used)
}

fn file_header(path: &str, target: Option<&str>) -> String {
    match target {
        Some(t) => format!("## {path} (target: {t})\n"),
        None => format!("## {path}\n"),
    }
}

fn render(ws: &Workspace, masks: &Masks, target_file: Option<u32>, target_label: Option<&str>, line_numbers: bool) -> String {
    let mut order: Vec<u32> = masks.files.keys().copied().filter(|f| Some(*f) != target_file).collect();
    order.sort_by(|a, b| ws.index.files[*a as usize].path.cmp(&ws.index.files[*b as usize].path));
    if let Some(t) = target_file {
        if masks.files.contains_key(&t) {
            order.push(t);
        }
    }
    let mut out = String::new();
    for f in order {
        let Some(text) = ws.text(f) else { continue };
        let mask = &masks.files[&f];
        if !out.is_empty() {
            out.push('\n');
        }
        let label = if Some(f) == target_file { target_label.or(Some("cursor")) } else { None };
        out.push_str(&file_header(&ws.index.files[f as usize].path, label));
        render_rows(&text, mask, line_numbers, &mut out);
    }
    out
}

fn render_rows(text: &Text, mask: &[bool], line_numbers: bool, out: &mut String) {
    let rows = text.rows() as usize;
    let mut gap = false;
    for r in 0..rows {
        if mask.get(r).copied().unwrap_or(false) {
            if gap {
                out.push_str(ELLIPSIS);
                out.push('\n');
                gap = false;
            }
            if line_numbers {
                out.push_str(&format!("{}| ", r + 1));
            }
            out.push_str(text.row(r as u32));
            out.push('\n');
        } else {
            gap = true;
        }
    }
    if gap {
        out.push_str(ELLIPSIS);
        out.push('\n');
    }
}

/// Signature view of a whole file: every function body hidden, everything else kept.
pub fn skeleton(ws: &Workspace, file: &str) -> Result<String> {
    let Some(&f) = ws.index.by_path.get(file) else { bail!("not indexed: {file} (unsupported language or ignored)") };
    let text = ws.text(f).ok_or_else(|| anyhow::anyhow!("cannot read {file}"))?;
    let mut mask = vec![true; text.rows() as usize];
    for s in &ws.index.files[f as usize].symbols {
        if s.kind == SymKind::Function {
            if let Some((lo, hi)) = s.hide {
                for r in lo..=hi.min(text.rows().saturating_sub(1)) {
                    mask[r as usize] = false;
                }
            }
        }
    }
    let mut out = String::new();
    render_rows(&text, &mask, false, &mut out);
    Ok(out)
}

struct Costs {
    sig: u32,
    full: u32,
    header: u32,
}

fn costs(text: &Text, s: &Symbol) -> Costs {
    match s.hide {
        Some((lo, hi)) => {
            let head = if lo > s.start_row { text.cost(s.start_row, lo - 1) } else { 0 };
            let tail = if hi < s.end_row { text.cost(hi + 1, s.end_row) } else { 0 };
            // +2 for the `⋮` row
            let shown = head + tail + 2;
            // Containers are only ever shown as headers; don't tokenize their interiors.
            let full = if s.kind == SymKind::Container { shown } else { head + tail + text.cost(lo, hi) };
            Costs { sig: shown, full, header: shown }
        }
        None => {
            let full = text.cost(s.start_row, s.end_row);
            Costs { sig: full, full, header: full }
        }
    }
}

struct Plan {
    masks_pieces: Vec<(SymId, Mode, f64)>,
}

fn pack(
    ws: &Workspace,
    scores: &[(SymId, f64)],
    bonus: &HashMap<SymId, f64>,
    capacity: u32,
    open: &HashSet<SymId>,
    open_files: &HashSet<u32>,
) -> Plan {
    let cfg = &ws.config.pack;
    let ix = &ws.index;
    // Build gate tree: file gate -> container gates (by ancestry) -> items.
    let mut items: Vec<Item> = Vec::new();
    let mut item_ids: Vec<(SymId, Vec<Mode>, f64)> = Vec::new();
    let mut file_gates: BTreeMap<u32, Gate> = BTreeMap::new();
    // container gates per file, keyed by symbol index; built lazily with parent links
    let mut cont: HashMap<SymId, Gate> = HashMap::new();
    let mut cont_parent: HashMap<SymId, Option<SymId>> = HashMap::new();
    let mut keys: Vec<GateKey> = Vec::new();

    let score_of: HashMap<SymId, f64> = scores.iter().copied().collect();
    // Count candidate tokens on all cores first; later lookups hit the per-row cache.
    scores.par_iter().for_each(|(id, _)| {
        if let Some(t) = ws.text(id.0) {
            let _ = costs(&t, ix.sym(*id));
            if let Some(p) = ix.sym(*id).parent {
                let _ = costs(&t, ix.sym((id.0, p)));
            }
        }
    });

    let ensure_cont =
        |id: SymId, cont: &mut HashMap<SymId, Gate>, keys: &mut Vec<GateKey>, cont_parent: &mut HashMap<SymId, Option<SymId>>| {
            let mut cur = Some(id);
            while let Some(c) = cur {
                if cont.contains_key(&c) {
                    break;
                }
                let s = ix.sym(c);
                let header = if open.contains(&c) { 0 } else { ws.text(c.0).map(|t| costs(&t, s).header).unwrap_or(0) };
                let open_value = if open.contains(&c) { 0.0 } else { score_of.get(&c).copied().unwrap_or(0.0) * cfg.header_value };
                keys.push(GateKey::Container(c));
                cont.insert(c, Gate { header, open_value, key: keys.len() - 1, ..Default::default() });
                let parent = s.parent.map(|p| (c.0, p));
                cont_parent.insert(c, parent);
                cur = parent;
            }
        };

    for &(id, score) in scores {
        let s = ix.sym(id);
        let Some(text) = ws.text(id.0) else { continue };
        let parent = s.parent.map(|p| (id.0, p));
        if s.kind == SymKind::Container {
            ensure_cont(id, &mut cont, &mut keys, &mut cont_parent);
            continue;
        }
        if let Some(p) = parent {
            ensure_cont(p, &mut cont, &mut keys, &mut cont_parent);
        }
        let c = costs(&text, s);
        let (options, modes) = if s.hide.is_some() && c.sig < c.full {
            let full = score + bonus.get(&id).copied().unwrap_or(0.0);
            (vec![(c.sig, score * cfg.sig_value), (c.full, full)], vec![Mode::Signature, Mode::Full])
        } else {
            (vec![(c.full, score + bonus.get(&id).copied().unwrap_or(0.0))], vec![Mode::Full])
        };
        items.push(Item { options });
        item_ids.push((id, modes, score));
        let it = items.len() - 1;
        match parent {
            Some(p) => cont.get_mut(&p).unwrap().items.push(it),
            None => {
                let g = file_gates.entry(id.0).or_insert_with(|| Gate { key: usize::MAX, ..Default::default() });
                g.items.push(it);
            }
        }
    }

    // Nest container gates (children first: deepest ids sorted descending by depth).
    let mut conts: Vec<SymId> = cont.keys().copied().collect();
    let depth = |id: SymId| ws.index.file(id).ancestors(id.1 as usize).len();
    conts.sort_by_key(|id| std::cmp::Reverse((depth(*id), *id)));
    for c in conts {
        let g = cont.remove(&c).unwrap();
        match cont_parent[&c] {
            Some(p) if cont.contains_key(&p) => cont.get_mut(&p).unwrap().children.push(g),
            _ => {
                let fg = file_gates.entry(c.0).or_insert_with(|| Gate { key: usize::MAX, ..Default::default() });
                fg.children.push(g);
            }
        }
    }
    let mut gates = Vec::new();
    for (f, mut g) in file_gates {
        keys.push(GateKey::File);
        g.key = keys.len() - 1;
        g.header = if open_files.contains(&f) { 0 } else { ws.tok.count(&file_header(&ix.files[f as usize].path, None)) + 1 };
        gates.push(g);
    }
    let sol = knapsack::solve(&gates, &items, capacity);
    let mut pieces = Vec::new();
    for (i, ch) in sol.choice.iter().enumerate() {
        if let Some(k) = ch {
            let (id, modes, score) = &item_ids[i];
            pieces.push((*id, modes[*k], *score));
        }
    }
    for k in sol.open {
        if let GateKey::Container(c) = keys[k] {
            if !open.contains(&c) {
                pieces.push((c, Mode::Header, score_of.get(&c).copied().unwrap_or(0.0)));
            }
        }
    }
    Plan { masks_pieces: pieces }
}

#[derive(Clone, Copy)]
enum GateKey {
    File,
    Container(SymId),
}

/// Build the context for a cursor position. The result never exceeds `req.budget` tokens.
pub fn build(ws: &Workspace, req: &Request) -> Result<Context> {
    let t0 = std::time::Instant::now();
    // Tiny budgets: shrink the forced part (target window, headers, imports) until it fits.
    for shrink in [1.0, 0.7, 0.5, 0.3, 0.15, 0.05] {
        if let Some(mut c) = build_with(ws, req, shrink)? {
            c.millis = t0.elapsed().as_millis();
            return Ok(c);
        }
    }
    let mut c = build_with(ws, req, 0.0)?.map(Ok).unwrap_or_else(|| build_forced(ws, req))?;
    c.millis = t0.elapsed().as_millis();
    Ok(c)
}

/// Last resort for absurdly small budgets: cut the rendering line by line.
fn build_forced(ws: &Workspace, req: &Request) -> Result<Context> {
    let mut c = build_unchecked(ws, req, 0.0)?;
    let mut lines: Vec<&str> = c.text.lines().collect();
    let mut text = c.text.clone();
    while ws.tok.count(&text) > req.budget && !lines.is_empty() {
        lines.pop();
        text = if lines.is_empty() { String::new() } else { lines.join("\n") + "\n" };
    }
    c.tokens = ws.tok.count(&text);
    c.text = text;
    Ok(c)
}

fn build_unchecked(ws: &Workspace, req: &Request, shrink: f64) -> Result<Context> {
    build_inner(ws, req, shrink, false).map(|c| c.expect("unchecked build always returns"))
}

fn build_with(ws: &Workspace, req: &Request, shrink: f64) -> Result<Option<Context>> {
    build_inner(ws, req, shrink, true)
}

fn build_inner(ws: &Workspace, req: &Request, shrink: f64, strict: bool) -> Result<Option<Context>> {
    let t0 = std::time::Instant::now();
    let ix = &ws.index;
    let Some(&fid) = ix.by_path.get(&req.file) else {
        bail!("not indexed: {} (unsupported language, ignored, or outside {})", req.file, ws.root.display())
    };
    let file = &ix.files[fid as usize];
    let text = ws.text(fid).ok_or_else(|| anyhow::anyhow!("cannot read {}", req.file))?;
    let row = req.line.saturating_sub(1).min(text.rows().saturating_sub(1));

    let mut map_text = String::new();
    let mut map_items = Vec::new();
    if req.map_ratio > 0.0 {
        let m = map(ws, ((req.budget as f64) * req.map_ratio.min(0.9)) as u32)?;
        map_text = m.text;
        map_items = m.included;
    }
    let map_tokens = ws.tok.count(&map_text);
    let budget = req.budget.saturating_sub(map_tokens + if map_text.is_empty() { 0 } else { 2 });

    let target = file.symbol_at(row).map(|i| (fid, i as u32));
    let cochange = ws.history.cochange(&file.path, req.history_from);
    let seeds = Seeds { target, loose_refs: file.file_refs.clone(), file: fid, cochange };
    let ranked = rank::personalized(ix, &seeds, &ws.config.rank);

    // ---- forced content: target, its ancestors' headers, the imports it uses ----
    let mut masks = Masks::default();
    let mut forced_cost = ws.tok.count(&file_header(&file.path, Some("x"))) + 4;
    let mut included: Vec<Included> = Vec::new();
    let mut open: HashSet<SymId> = HashSet::new();
    let open_files: HashSet<u32> = [fid].into_iter().collect();
    let mut target_refs: HashSet<&str> = HashSet::new();
    let target_label = target.map(|t| ix.sym(t).qual.clone());

    let push = |inc: &mut Vec<Included>, id: SymId, mode: Mode, score: f64| {
        let s = ws.index.sym(id);
        inc.push(Included {
            file: ws.index.file(id).path.clone(),
            symbol: s.qual.clone(),
            kind: s.kind.label(),
            mode,
            score,
            start_line: s.start_row + 1,
            end_line: s.end_row + 1,
        });
    };

    match target {
        Some(t) => {
            let s = ix.sym(t);
            target_refs.extend(s.refs.iter().map(String::as_str));
            let full = text.cost(s.start_row, s.end_row);
            let cap = (budget as f64 * ws.config.pack.target_share * shrink) as u32;
            if full <= cap {
                masks.apply(ws, fid, s, Mode::Full, None);
                forced_cost += full;
                push(&mut included, t, Mode::Full, 1.0);
            } else {
                // Too large: keep its outline and the rows around the cursor.
                let (lo, hi) = window_bounds(s);
                let head = if lo > s.start_row { text.cost(s.start_row, lo - 1) } else { 0 };
                let tail = if hi < s.end_row { text.cost(hi + 1, s.end_row) } else { 0 };
                let outline = head + tail + 4;
                let (a, b, used) = grow_window(&text, lo, hi, row, outline, cap);
                masks.apply(ws, fid, s, Mode::Window, Some((a, b)));
                forced_cost += used;
                push(&mut included, t, Mode::Window, 1.0);
            }
            open.insert(t);
            for a in file.ancestors(t.1 as usize) {
                let id = (fid, a as u32);
                let sa = ix.sym(id);
                let h = costs(&text, sa).header;
                if shrink < 0.5 || forced_cost + h > budget {
                    break;
                }
                masks.apply(ws, fid, sa, Mode::Header, None);
                forced_cost += h;
                open.insert(id);
                push(&mut included, id, Mode::Header, 1.0);
            }
        }
        None => {
            // Cursor between definitions: show the rows around it.
            let cap = (budget as f64 * ws.config.pack.target_share * shrink) as u32;
            let (a, b, used) = grow_window(&text, row.saturating_sub(15), (row + 15).min(text.rows().saturating_sub(1)), row, 0, cap);
            masks.show(ws, fid, a, b);
            forced_cost += used;
            target_refs.extend(file.file_refs.iter().map(String::as_str));
        }
    }
    for imp in &file.imports {
        if imp.names.iter().any(|n| target_refs.contains(n.as_str())) {
            let c = text.cost(imp.start_row, imp.end_row);
            if shrink >= 0.5 && forced_cost + c <= budget {
                masks.show(ws, fid, imp.start_row, imp.end_row);
                forced_cost += c;
            }
        }
    }

    // ---- candidates ----
    let mut scored: Vec<(SymId, f64)> = ranked.into_iter().filter(|(id, _)| !open.contains(id)).collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    scored.truncate(ws.config.pack.candidates);
    let top = scored.first().map(|x| x.1).unwrap_or(1.0).max(1e-12);
    for s in &mut scored {
        s.1 /= top;
    }
    // Skip symbols already fully inside the target's rows.
    if let Some(t) = target {
        let ts = ix.sym(t);
        scored.retain(|(id, _)| !(id.0 == fid && ts.start_row <= ix.sym(*id).start_row && ix.sym(*id).end_row <= ts.end_row));
    }

    // Proximity prior: definitions near the cursor in the same file tend to change together.
    let pk = &ws.config.pack;
    let mut bonus: HashMap<SymId, f64> = HashMap::new();
    if pk.proximity > 0.0 {
        for (id, _) in &scored {
            if id.0 == fid {
                let s = ix.sym(*id);
                let d = if row < s.start_row { s.start_row - row } else { row.saturating_sub(s.end_row) } as f64;
                bonus.insert(*id, pk.proximity * (-d / pk.proximity_rows.max(1.0)).exp());
            }
        }
    }

    let mut capacity = budget.saturating_sub(forced_cost);
    let mut pieces;
    loop {
        let plan = pack(ws, &scored, &bonus, capacity, &open, &open_files);
        pieces = plan.masks_pieces;
        let mut trial = Masks { files: masks.files.clone() };
        // `masks` keeps only forced rows; each attempt starts from it.
        for &(id, mode, _) in &pieces {
            trial.apply(ws, id.0, ix.sym(id), mode, None);
        }
        let local = render(ws, &trial, Some(fid), target_label.as_deref(), req.line_numbers);
        let total = ws.tok.count(&local) + map_tokens + if map_text.is_empty() { 0 } else { 2 };
        if total > req.budget && capacity == 0 && strict {
            return Ok(None);
        }
        if total <= req.budget || capacity == 0 {
            let text_out = if map_text.is_empty() { local } else { format!("{map_text}\n{local}") };
            for &(id, mode, score) in &pieces {
                push(&mut included, id, mode, score);
            }
            included.sort_by(|a, b| a.file.cmp(&b.file).then(a.start_line.cmp(&b.start_line)));
            let mut all = map_items;
            all.extend(included);
            return Ok(Some(Context {
                tokens: total,
                text: text_out,
                budget: req.budget,
                target: target_label,
                file: req.file.clone(),
                line: req.line,
                included: all,
                millis: t0.elapsed().as_millis(),
            }));
        }
        // Estimates were optimistic (row joins, ellipses): shrink and retry.
        let over = total - req.budget;
        capacity = capacity.saturating_sub(over + capacity / 50 + 1);
    }
}

/// Cursor-independent repo map: the globally most central symbols as signatures.
pub fn map(ws: &Workspace, budget: u32) -> Result<Context> {
    let t0 = std::time::Instant::now();
    let ranks = ws.global_rank();
    let mut scored: Vec<(SymId, f64)> = ranks.iter().map(|(k, v)| (*k, *v)).collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    scored.truncate(ws.config.pack.candidates);
    let top = scored.first().map(|x| x.1).unwrap_or(1.0).max(1e-12);
    // Signatures only: a map is about what exists, not how it works.
    let mut capacity = budget;
    loop {
        let plan = pack_signatures(ws, &scored, top, capacity);
        let mut masks = Masks::default();
        for &(id, mode, _) in &plan {
            masks.apply(ws, id.0, ws.index.sym(id), mode, None);
        }
        let text = render(ws, &masks, None, None, false);
        let tokens = ws.tok.count(&text);
        if tokens <= budget || capacity == 0 {
            let mut included: Vec<Included> = plan
                .iter()
                .map(|&(id, mode, score)| {
                    let s = ws.index.sym(id);
                    Included {
                        file: ws.index.file(id).path.clone(),
                        symbol: s.qual.clone(),
                        kind: s.kind.label(),
                        mode,
                        score,
                        start_line: s.start_row + 1,
                        end_line: s.end_row + 1,
                    }
                })
                .collect();
            included.sort_by(|a, b| a.file.cmp(&b.file).then(a.start_line.cmp(&b.start_line)));
            return Ok(Context {
                text,
                tokens,
                budget,
                target: None,
                file: String::new(),
                line: 0,
                included,
                millis: t0.elapsed().as_millis(),
            });
        }
        capacity = capacity.saturating_sub(tokens - budget + capacity / 50 + 1);
    }
}

fn pack_signatures(ws: &Workspace, scored: &[(SymId, f64)], top: f64, capacity: u32) -> Vec<(SymId, Mode, f64)> {
    let mut sig_only: Vec<(SymId, f64)> = scored.iter().map(|&(id, s)| (id, s / top)).collect();
    sig_only.sort_by_key(|x| x.0);
    let mut ws_cfg = ws.config.pack.clone();
    ws_cfg.sig_value = 1.0;
    pack_with(ws, &sig_only, capacity, &ws_cfg)
}

fn pack_with(ws: &Workspace, scored: &[(SymId, f64)], capacity: u32, cfg: &crate::config::Pack) -> Vec<(SymId, Mode, f64)> {
    // Same solver, but full bodies are not offered.
    let ix = &ws.index;
    let mut items = Vec::new();
    let mut ids = Vec::new();
    let mut gates: BTreeMap<u32, Gate> = BTreeMap::new();
    let mut cont_items: HashMap<SymId, Vec<usize>> = HashMap::new();
    for &(id, score) in scored {
        let s = ix.sym(id);
        if s.kind == SymKind::Container {
            continue;
        }
        let Some(text) = ws.text(id.0) else { continue };
        let c = costs(&text, s);
        items.push(Item { options: vec![(c.sig, score * cfg.sig_value)] });
        ids.push((id, score));
        let it = items.len() - 1;
        match s.parent {
            Some(p) => cont_items.entry((id.0, p)).or_default().push(it),
            None => gates.entry(id.0).or_default().items.push(it),
        }
    }
    let mut keys: Vec<Option<SymId>> = Vec::new();
    for (cid, its) in cont_items {
        // Flatten nesting for the map: the outermost chain's headers are summed.
        let Some(text) = ws.text(cid.0) else { continue };
        let mut header = 0;
        let mut cur = Some(cid);
        while let Some(c) = cur {
            header += costs(&text, ix.sym(c)).header;
            cur = ix.sym(c).parent.map(|p| (c.0, p));
        }
        keys.push(Some(cid));
        gates.entry(cid.0).or_default().children.push(Gate { header, items: its, key: keys.len() - 1, ..Default::default() });
    }
    let mut list = Vec::new();
    for (f, mut g) in gates {
        g.header = ws.tok.count(&file_header(&ix.files[f as usize].path, None)) + 1;
        keys.push(None);
        g.key = keys.len() - 1;
        g.children.sort_by_key(|c| keys[c.key]);
        list.push(g);
    }
    let sol = knapsack::solve(&list, &items, capacity);
    let mut out: Vec<(SymId, Mode, f64)> = Vec::new();
    for (i, ch) in sol.choice.iter().enumerate() {
        if ch.is_some() {
            out.push((ids[i].0, Mode::Signature, ids[i].1));
        }
    }
    for k in sol.open {
        if let Some(c) = keys[k] {
            let mut cur = Some(c);
            while let Some(x) = cur {
                out.push((x, Mode::Header, 0.0));
                cur = ix.sym(x).parent.map(|p| (x.0, p));
            }
        }
    }
    out.sort_by_key(|x| (x.0, x.1));
    out.dedup_by_key(|x| x.0);
    out
}
